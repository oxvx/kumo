//! The terminal interface, drawn inline below the shell prompt as a conversation. The worker thread
//! runs the engine and sends its questions and results over a channel; the calling thread reads
//! the keys, prints the finished notes and redraws the live area after every event.

mod app;
mod input;
mod output;
mod restore;
#[cfg(test)]
mod testing;
mod theme;
mod view;
mod wording;
mod worker;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use ratatui::backend::{Backend, CrosstermBackend};
use ratatui::crossterm::event::{
    self, EnableBracketedPaste, Event as TerminalEvent, KeyEvent, KeyEventKind,
};
use ratatui::crossterm::{execute, terminal};
use ratatui::{Terminal, TerminalOptions, Viewport};
use zeroize::Zeroizing;

use crate::crypto::kdf::KdfParams;
use crate::env::Env;
use crate::ops::settings;
use crate::proc::Running;
use crate::tui::app::{App, Effect, SettingsInfo};
use crate::tui::output::Output;
use crate::tui::restore::{RestoreTerminal, Sigterm, UPDATE_CHECK_THREAD};
use crate::tui::view::HeldSize;
use crate::tui::worker::FromWorker;
use crate::update;

/// How long to wait for a key before checking the worker's channel again.
const KEY_WAIT: Duration = Duration::from_millis(50);

/// How long a forced quit waits for the worker to end after stopping its command.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// Everything the drawing thread waits for.
pub(crate) enum Event {
    Key(KeyEvent),
    /// Text pasted in the terminal, which may be a passphrase.
    Paste(Zeroizing<String>),
    Resize,
    Worker(Box<FromWorker>),
    /// The worker started (`true`) or finished (`false`) running a command that uses the network or
    /// a command of an update.
    Network(bool),
}

impl From<FromWorker> for Event {
    fn from(event: FromWorker) -> Self {
        Self::Worker(Box::new(event))
    }
}

/// Shows the length of a paste, never its text.
impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Key(key) => f.debug_tuple("Key").field(key).finish(),
            Self::Paste(text) => write!(f, "Paste({} chars)", text.chars().count()),
            Self::Resize => f.write_str("Resize"),
            Self::Worker(event) => f.debug_tuple("Worker").field(event).finish(),
            Self::Network(active) => f.debug_tuple("Network").field(active).finish(),
        }
    }
}

/// Why [`run`] returned.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Exit {
    /// The user quit.
    Quit,
    /// kumo was updated: this program, the new kumo, is to be started in its place.
    Restart(PathBuf),
}

/// Runs kumo in the terminal until the user quits or updates it. `kdf` is used only to create a new
/// data key, and `hostname` is offered as the name of this machine. `in_terminal_app` is whether the
/// terminal is Terminal.app. Fails before touching anything when stdin or stdout is not a terminal.
/// Checks for a new version on another thread, which runs until its check or the process ends; the
/// next run uses what it found.
pub fn run(env: &Env, kdf: KdfParams, hostname: &str, in_terminal_app: bool) -> io::Result<Exit> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("stdin and stdout must be a terminal"));
    }
    let panic_reports = restore::set_panic_hook();
    let sigterm = Sigterm::listen()?;
    terminal::enable_raw_mode()?;
    let _restore = RestoreTerminal;
    execute!(io::stdout(), EnableBracketedPaste)?;
    let options = TerminalOptions {
        viewport: Viewport::Inline(view::LIVE_ROWS),
    };
    let output = Output::stdout()?;
    // Starts listening for resizes before the size is read.
    event::poll(Duration::ZERO)?;
    let backend = HeldSize::new(CrosstermBackend::new(&output))?;
    let mut terminal = Terminal::with_options(backend, options)?;
    let appearance = settings::stored_theme(env).unwrap_or(theme::DEFAULT);
    let paths = env.paths();
    let info = SettingsInfo {
        data_repo: paths.data_repo,
        config: paths.config,
        exe: env.current_exe.clone(),
    };
    let (events_tx, events) = mpsc::channel();
    let worker = worker::spawn(env.clone(), kdf, events_tx);
    let mut app = App::new(app::suggested_machine_name(hostname), appearance, info)
        .with_newer(update::newer(env));
    check_for_update(env.clone());
    let mut effect = Some(app.start());
    let mut rows = view::LIVE_ROWS;
    let mut last_shown = None;
    let exit = loop {
        let theme = theme::of(app.appearance());
        let wanted = view::live_rows(app.screen());
        let quitting = matches!(
            effect,
            Some(Effect::Quit | Effect::ForceQuit | Effect::Restart(_))
        );
        if wanted != rows && !quitting {
            view::set_live_rows(&mut terminal, wanted)?;
            rows = wanted;
        }
        // Without a cell to print in, the notes wait until the terminal is resized.
        if terminal.size()?.area() > 0 {
            view::print_notes(&mut terminal, &app.take_notes(), theme, rows)?;
        }
        match effect.take() {
            Some(Effect::Run(job)) => worker.send(job),
            Some(Effect::Answer(answer)) => worker.answer(answer),
            // A version that could not be recorded as skipped is asked about again.
            Some(Effect::SkipVersion(version)) => drop(update::skip(env, version)),
            Some(Effect::Quit) => break Exit::Quit,
            Some(Effect::Restart(program)) => break Exit::Restart(program),
            Some(Effect::ForceQuit) => {
                let cleared = clear_live_area(&mut terminal, &output);
                worker.stop(&events, STOP_WAIT);
                cleared?;
                restore::check_panics(&panic_reports)?;
                return Ok(Exit::Quit);
            }
            None => {}
        }
        let shown = view::draw_live(&mut terminal, last_shown.as_ref(), &app, env.now(), theme)?;
        output.send()?;
        let mut clear = || {
            view::follow_resize(&mut terminal, &shown, rows, in_terminal_app)?;
            clear_live_area(&mut terminal, &output)
        };
        let network_changed = || {
            let active = worker.uses_network();
            (active != app.network()).then_some(active)
        };
        match next_event(&events, &panic_reports, &sigterm, network_changed) {
            Ok(Some(event)) => {
                view::follow_resize(&mut terminal, &shown, rows, in_terminal_app)?;
                effect = app.update(event);
            }
            Ok(None) => return Err(restore::end_by_sigterm(clear)),
            Err(e) => {
                let _ = clear();
                return Err(e);
            }
        }
        last_shown = Some(shown);
    };
    clear_live_area(&mut terminal, &output)?;
    worker.shut_down();
    restore::check_panics(&panic_reports)?;
    if exit != Exit::Quit && sigterm.arrived() {
        return Err(restore::end_by_sigterm(|| Ok(())));
    }
    Ok(exit)
}

/// Starts the check for a new version. It reports nothing: when it cannot be made, a later run
/// makes it.
fn check_for_update(env: Env) {
    let check = move || update::check_if_due(&env, &Running::default());
    let _ = thread::Builder::new()
        .name(UPDATE_CHECK_THREAD.to_owned())
        .spawn(check);
}

/// Erases the live area of a `terminal` that writes to `output`, leaves the cursor on its second
/// row, one blank row below the last note, and sends the output.
fn clear_live_area<B: Backend<Error = io::Error>>(
    terminal: &mut Terminal<B>,
    output: &Output<impl Write>,
) -> io::Result<()> {
    let mut below = terminal.get_frame().area().as_position();
    below.y = below.y.saturating_add(1);
    view::clear_live_rows(terminal)?;
    terminal.set_cursor_position(below)?;
    output.send()
}

/// A message from the worker if there is one, else [`Event::Network`] when `network_changed`
/// returns a value, else a key press, paste or resize, waiting until there is any; `None` when
/// SIGTERM has arrived. Fails when the worker has ended, which it does here only by panicking. Keys
/// are read on the drawing thread.
fn next_event(
    worker_events: &Receiver<Event>,
    panic_reports: &Receiver<String>,
    sigterm: &Sigterm,
    network_changed: impl Fn() -> Option<bool>,
) -> io::Result<Option<Event>> {
    loop {
        if sigterm.arrived() {
            return Ok(None);
        }
        match worker_events.try_recv() {
            Ok(event) => return Ok(Some(event)),
            Err(TryRecvError::Disconnected) => {
                restore::check_panics(panic_reports)?;
                return Err(io::Error::other("stopped after an internal error"));
            }
            Err(TryRecvError::Empty) => {}
        }
        if let Some(active) = network_changed() {
            return Ok(Some(Event::Network(active)));
        }
        if event::poll(KEY_WAIT)? {
            match event::read()? {
                TerminalEvent::Key(key) if key.kind == KeyEventKind::Press => {
                    return Ok(Some(Event::Key(key)));
                }
                TerminalEvent::Paste(text) => {
                    return Ok(Some(Event::Paste(Zeroizing::new(text))));
                }
                TerminalEvent::Resize(..) => return Ok(Some(Event::Resize)),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use ratatui::layout::Rect;

    use super::*;

    fn sigterm(arrived: bool) -> Sigterm {
        Sigterm(Arc::new(AtomicBool::new(arrived)))
    }

    #[test]
    fn clearing_the_live_area_is_sent() {
        let output = Output::new(Vec::new());
        let options = TerminalOptions {
            viewport: Viewport::Fixed(Rect::new(0, 4, 20, 3)),
        };
        let backend = CrosstermBackend::new(&output);
        let mut terminal = Terminal::with_options(backend, options).unwrap();
        clear_live_area(&mut terminal, &output).unwrap();
        drop(terminal);
        assert_eq!(
            String::from_utf8(output.into_inner()).unwrap(),
            "\x1b[?2026h\x1b[5;1H\x1b[J\x1b[6;1H\x1b[?2026l"
        );
    }

    #[test]
    fn sigterm_comes_before_the_events_of_the_worker() {
        let (events_tx, events) = mpsc::channel();
        let (_reports_tx, reports) = mpsc::channel();
        events_tx.send(Event::Resize).unwrap();
        assert!(matches!(
            next_event(&events, &reports, &sigterm(true), || None),
            Ok(None)
        ));
        assert!(matches!(
            next_event(&events, &reports, &sigterm(false), || None),
            Ok(Some(Event::Resize))
        ));
    }

    #[test]
    fn a_change_in_network_use_comes_after_the_events_of_the_worker() {
        let (events_tx, events) = mpsc::channel();
        let (_reports_tx, reports) = mpsc::channel();
        events_tx.send(Event::Resize).unwrap();
        let next = || next_event(&events, &reports, &sigterm(false), || Some(true));
        assert!(matches!(next(), Ok(Some(Event::Resize))));
        assert!(matches!(next(), Ok(Some(Event::Network(true)))));
    }

    #[test]
    fn the_end_of_the_worker_is_an_error_with_its_panic() {
        let (events_tx, events) = mpsc::channel();
        let (reports_tx, reports) = mpsc::channel();
        drop(events_tx);
        reports_tx.send("panicked at a.rs:1:2".to_owned()).unwrap();
        assert_eq!(
            next_event(&events, &reports, &sigterm(false), || None)
                .unwrap_err()
                .to_string(),
            "stopped after an internal error: panicked at a.rs:1:2"
        );
    }
}

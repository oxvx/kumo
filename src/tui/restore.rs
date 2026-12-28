//! Restoring the terminal when kumo quits, fails, panics or gets SIGTERM.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::DisableBracketedPaste;
use ratatui::crossterm::terminal::EndSynchronizedUpdate;
use ratatui::crossterm::{execute, terminal};
use signal_hook::consts::{SIGTERM, SIGTTIN, SIGTTOU};
use signal_hook::flag;
use signal_hook::low_level::emulate_default_handler;

use crate::error::printable;

pub(super) struct RestoreTerminal;

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        restore(&mut io::stdout());
    }
}

/// The name of the thread that checks for a new version of kumo.
pub(super) const UPDATE_CHECK_THREAD: &str = "update-check";

/// Sets a panic hook that restores the terminal before a panic on this thread, the drawing thread,
/// is reported. A panic on [`UPDATE_CHECK_THREAD`] is ignored. The report of a panic on another
/// thread is sent to the returned receiver, and the terminal is left as it is.
pub(super) fn set_panic_hook() -> Receiver<String> {
    let drawing = thread::current().id();
    let (reports, worker_reports) = mpsc::channel();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if thread::current().id() == drawing {
            restore(&mut io::stdout());
            previous_hook(info);
        } else if thread::current().name() != Some(UPDATE_CHECK_THREAD) {
            let _ = reports.send(printable(&info.to_string()));
        }
    }));
    worker_reports
}

/// Fails with the first of `reports`, when there is one.
pub(super) fn check_panics(reports: &Receiver<String>) -> io::Result<()> {
    match reports.try_recv() {
        Ok(report) => Err(io::Error::other(format!(
            "stopped after an internal error: {report}"
        ))),
        Err(_) => Ok(()),
    }
}

/// Whether SIGTERM has arrived. The first one only sets this; the next one ends kumo at once.
pub(super) struct Sigterm(pub(super) Arc<AtomicBool>);

impl Sigterm {
    pub(super) fn listen() -> io::Result<Self> {
        let arrived = Arc::new(AtomicBool::new(false));
        // Runs before the flag is set by the same signal, so only a second signal ends kumo here.
        flag::register_conditional_default(SIGTERM, Arc::clone(&arrived))?;
        flag::register(SIGTERM, Arc::clone(&arrived))?;
        // Reading a key in the background raises SIGTTIN, which stops kumo before it looks at the
        // flag. After SIGTERM it ends kumo instead; the default action must be registered last.
        flag::register_conditional_shutdown(SIGTTIN, 128 + SIGTERM, Arc::clone(&arrived))?;
        flag::register_conditional_default(SIGTTIN, Arc::new(AtomicBool::new(true)))?;
        Ok(Self(arrived))
    }

    pub(super) fn arrived(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Restores the terminal, erasing the live area with `clear`, and ends kumo by SIGTERM. Returns
/// only when that fails. In the background, where the terminal belongs to the shell, leaving raw
/// mode raises SIGTTOU, which ends kumo before it writes anything.
pub(super) fn end_by_sigterm(clear: impl FnOnce() -> io::Result<()>) -> io::Error {
    let always = Arc::new(AtomicBool::new(true));
    let _ = flag::register_conditional_shutdown(SIGTTOU, 128 + SIGTERM, always);
    let _ = terminal::disable_raw_mode();
    let _ = clear();
    restore(&mut io::stdout());
    let _ = emulate_default_handler(SIGTERM);
    io::Error::other("ended by SIGTERM")
}

/// Turns raw mode off, and writes to `out` what ends a synchronized update, turns bracketed paste
/// off and shows the cursor, whether or not they were changed.
fn restore(out: &mut impl Write) {
    let _ = terminal::disable_raw_mode();
    let _ = execute!(out, EndSynchronizedUpdate, DisableBracketedPaste, Show);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_ends_an_update_turns_bracketed_paste_off_and_shows_the_cursor() {
        let mut out = Vec::new();
        restore(&mut out);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "\x1b[?2026l\x1b[?2004l\x1b[?25h"
        );
    }

    #[test]
    fn a_reported_panic_is_an_error_with_the_report() {
        let (reports, received) = mpsc::channel();
        assert!(check_panics(&received).is_ok());
        reports.send("panicked at a.rs:1:2".to_owned()).unwrap();
        assert_eq!(
            check_panics(&received).unwrap_err().to_string(),
            "stopped after an internal error: panicked at a.rs:1:2"
        );
    }
}

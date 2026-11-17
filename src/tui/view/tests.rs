use std::time::Duration;

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::*;
use crate::tui::Event;
use crate::tui::app::Note;
use crate::tui::worker::{Done, FromWorker, Outcome, Question};

/// 2023-11-14T22:13:20Z.
const NOW: u64 = 1_700_000_000;

const WIDTH: u16 = 80;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW)
}

/// `app`'s live area drawn on a test terminal of exactly its size.
fn drawn(app: &App) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, LIVE_ROWS)).unwrap();
    terminal.draw(|frame| draw(frame, app, now())).unwrap();
    terminal
}

/// The rows of `buffer` as text, without styles. The cell after a wide character is skipped.
fn text(buffer: &Buffer) -> Vec<String> {
    (0..buffer.area.height)
        .map(|y| {
            let mut row = String::new();
            let mut x = 0;
            while x < buffer.area.width {
                let symbol = buffer[(x, y)].symbol();
                row.push_str(symbol);
                x += u16::try_from(Span::raw(symbol).width().max(1)).unwrap();
            }
            row.trim_end().to_owned()
        })
        .collect()
}

fn rendered(app: &App) -> Vec<String> {
    text(drawn(app).backend().buffer())
}

fn shows(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line.contains(text))
}

fn done(outcome: Outcome, status: Option<RepoStatus>) -> Event {
    Event::Worker(FromWorker::Done(Done { outcome, status }))
}

fn status(last_sync: Option<u64>, unpushed: Option<u32>) -> RepoStatus {
    RepoStatus {
        machine_name: "Work Mac".parse().unwrap(),
        tracked: 3,
        last_sync,
        unpushed,
    }
}

fn on_menu(status: Option<RepoStatus>) -> App {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.update(done(Outcome::Opened, status));
    app
}

fn press(app: &mut App, code: KeyCode) {
    app.update(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[test]
fn the_menu_and_the_status_line() {
    let lines = rendered(&on_menu(Some(status(Some(NOW - 300), Some(2)))));
    assert!(shows(&lines, "›  Sync    Files    Quit"), "{lines:#?}");
    let status = lines.last().unwrap();
    assert_eq!(
        *status,
        format!("kumo {VERSION} · Work Mac · 3 files · last sync 5 min ago · 2 commits not pushed")
    );
    let status = rendered(&on_menu(None)).pop().unwrap();
    assert_eq!(status, format!("kumo {VERSION} · not set up"));
}

#[test]
fn a_passphrase_is_drawn_masked() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    app.update(Event::Worker(FromWorker::Ask(Question::Passphrase {
        retry: false,
    })));
    for c in "hunter2x".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let lines = rendered(&app);
    assert!(!shows(&lines, "hunter2x"), "{lines:#?}");
    assert!(shows(&lines, "Passphrase › ••••••••"), "{lines:#?}");
}

#[test]
fn a_long_input_is_shifted_to_keep_the_cursor_visible() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('f'));
    for _ in 0..100 {
        press(&mut app, KeyCode::Char('x'));
    }
    press(&mut app, KeyCode::Char('y'));
    let mut terminal = drawn(&app);
    terminal
        .backend_mut()
        .assert_cursor_position((WIDTH - 1, 1));
    let row = &text(terminal.backend().buffer())[1];
    assert!(row.ends_with("xxy"), "{row}");
}

#[test]
fn notes_print_above_the_live_area() {
    let options = TerminalOptions {
        viewport: Viewport::Inline(LIVE_ROWS),
    };
    let mut terminal =
        Terminal::with_options(TestBackend::new(WIDTH, LIVE_ROWS + 6), options).unwrap();
    let notes = [
        Note::Heading("Sync"),
        Note::Entered {
            label: "Passphrase",
            value: "••••".to_owned(),
        },
        Note::Done("Synced.".to_owned()),
        Note::Failed("first\nsecond".to_owned()),
    ];
    print_notes(&mut terminal, &notes).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[..6],
        [
            "",
            "● Sync",
            "  Passphrase › ••••",
            "  ✓ Synced.",
            "  ✗ first",
            "    second"
        ]
    );
}

#[test]
fn a_long_note_wraps_instead_of_being_cut() {
    let options = TerminalOptions {
        viewport: Viewport::Inline(LIVE_ROWS),
    };
    let mut terminal =
        Terminal::with_options(TestBackend::new(20, LIVE_ROWS + 8), options).unwrap();
    let notes = [
        Note::Info("a".repeat(30)),
        Note::Info("one two three four five".to_owned()),
        Note::Detail("가나다라마바사아자차".to_owned()),
        Note::Hint("first\nsecond"),
    ];
    print_notes(&mut terminal, &notes).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[..8],
        [
            format!("  {}", "a".repeat(18)),
            "a".repeat(12),
            "  one two three four".to_owned(),
            "five".to_owned(),
            "    가나다라마바사아".to_owned(),
            "자차".to_owned(),
            "  first".to_owned(),
            "  second".to_owned(),
        ]
    );
}

#[test]
fn wrapping_keeps_styles_and_skips_rows_of_spaces() {
    let line = Line::from(vec![Span::raw("  "), Span::styled("abcdef", theme::TITLE)]);
    let rows = notes::wrap(line, 5);
    let texts: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["  abc", "def"]);
    assert_eq!(rows[1].spans[0].style, theme::TITLE);
}

#[test]
fn ago_uses_the_largest_whole_unit() {
    let ago = |then| super::ago(now(), then);
    assert_eq!(ago(None), "never");
    assert_eq!(ago(Some(NOW - 59)), "just now");
    assert_eq!(ago(Some(NOW - 60)), "1 min ago");
    assert_eq!(ago(Some(NOW - 7_200)), "2 h ago");
    assert_eq!(ago(Some(NOW - 86_400)), "1 day ago");
    assert_eq!(ago(Some(NOW - 3 * 86_400)), "3 days ago");
    assert_eq!(ago(Some(NOW + 10)), "just now");
}

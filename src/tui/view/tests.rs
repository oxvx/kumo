use std::time::Duration;

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::*;
use crate::tui::Event;
use crate::tui::app::{DiffKind, DiffLine, MenuItem, Note};
use crate::tui::theme;
use crate::tui::worker::{Done, FromWorker, Outcome, Question};

/// The theme every test draws in.
const THEME: &Theme = &theme::DARK;

/// 2023-11-14T22:13:20Z.
const NOW: u64 = 1_700_000_000;

const WIDTH: u16 = 80;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW)
}

/// `app`'s live area drawn on a test terminal of exactly its size.
fn drawn(app: &App) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(WIDTH, LIVE_ROWS)).unwrap();
    terminal
        .draw(|frame| draw(frame, app, now(), THEME))
        .unwrap();
    terminal
}

/// An inline test terminal `width` cells wide, with the live area at the bottom and `extra_rows`
/// rows above it.
fn inline_terminal(width: u16, extra_rows: u16) -> Terminal<TestBackend> {
    let options = TerminalOptions {
        viewport: Viewport::Inline(LIVE_ROWS),
    };
    Terminal::with_options(TestBackend::new(width, LIVE_ROWS + extra_rows), options).unwrap()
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
    let opened = Outcome::Opened {
        merge_undone: false,
    };
    app.update(done(opened, status));
    app
}

fn press(app: &mut App, code: KeyCode) {
    app.update(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

/// The column where `part` starts in `line`.
fn column(line: &str, part: &str) -> u16 {
    let at = line
        .find(part)
        .unwrap_or_else(|| panic!("{part} in {line}"));
    u16::try_from(line[..at].chars().count()).unwrap()
}

#[test]
fn the_menu_shows_the_selected_description_and_the_status_line() {
    let mut app = on_menu(Some(status(Some(NOW - 300), Some(2))));
    let lines = rendered(&app);
    assert_eq!(lines.len(), usize::from(LIVE_ROWS));
    assert_eq!(lines[0], "");
    assert!(lines[1].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[2], "›  Sync    Files    Quit");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4], MenuItem::Sync.description());
    assert!(lines[5].contains("Enter choose"), "{lines:#?}");
    assert_eq!(
        lines[6],
        format!("kumo {VERSION} · Work Mac · 3 files · last sync 5 min ago · 2 commits not pushed")
    );
    assert_eq!(lines[7], "");

    press(&mut app, KeyCode::Right);
    assert_eq!(rendered(&app)[4], MenuItem::Files.description());
    let status = rendered(&on_menu(None)).swap_remove(6);
    assert_eq!(status, format!("kumo {VERSION} · not set up"));
}

#[test]
fn the_menu_keys_and_status_line_are_colored() {
    let terminal = drawn(&on_menu(Some(status(Some(NOW - 300), Some(2)))));
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    let style = |line: usize, part| buffer[(column(&lines[line], part), cells(line))].style();
    assert_eq!(style(2, "Sync").bg, THEME.selected.bg);
    assert_ne!(style(2, "Files").bg, THEME.selected.bg);
    assert_eq!(style(5, "Enter").fg, THEME.key.fg);
    assert_eq!(style(5, "choose").fg, THEME.text.fg);
    assert_eq!(style(5, "·").fg, THEME.rule.fg);
    assert_eq!(style(6, "Work Mac").fg, THEME.value.fg);
    assert_eq!(style(6, "3 files").fg, THEME.count.fg);
    assert_eq!(style(6, "2 commits").fg, THEME.pending.fg);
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
        .assert_cursor_position((WIDTH - 1, 2));
    let lines = text(terminal.backend().buffer());
    assert!(lines[2].ends_with("xxy"), "{lines:#?}");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4], "The whole file is encrypted.");
}

#[test]
fn a_wide_character_cut_by_the_shift_is_shifted_out_whole() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('f'));
    // "Path › ~/" is 9 cells, so after 40 two-cell characters the cursor is at column 89 and a
    // shift of 10 cells would end inside the first of them.
    for _ in 0..40 {
        press(&mut app, KeyCode::Char('가'));
    }
    let mut terminal = drawn(&app);
    terminal
        .backend_mut()
        .assert_cursor_position((WIDTH - 2, 2));
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2], "가".repeat(39), "{lines:#?}");
}

#[test]
fn the_second_passphrase_is_typed_on_the_second_row() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    app.update(Event::Worker(FromWorker::Ask(Question::NewPassphrase)));
    for code in [KeyCode::Char('a'), KeyCode::Enter, KeyCode::Char('b')] {
        press(&mut app, code);
    }
    let mut terminal = drawn(&app);
    terminal.backend_mut().assert_cursor_position((9, 3));
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2..4], ["New passphrase › •", "Again › •"]);
    assert!(lines[4].starts_with('─'), "{lines:#?}");
}

#[test]
fn busy_shows_its_label_and_stopped_shows_its_keys() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    let lines = rendered(&app);
    assert_eq!(lines[2], "Opening the data repository…");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4..6], ["", ""]);

    app.update(done(Outcome::Failed(crate::Error::PushRejected), None));
    let lines = rendered(&app);
    assert_eq!(lines[2], "");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4..6], ["", "r try again · q quit"]);
}

#[test]
fn the_banner_is_cut_instead_of_wrapped() {
    let beside = notes::CLOUD_ART[0].chars().count() + 4;
    let mut terminal = inline_terminal(cells(beside + 6), 4);
    print_notes(&mut terminal, &[Note::Banner], THEME).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2], format!("{}A soft", " ".repeat(beside)));
    assert_eq!(lines[3], format!("{}~/.kum", " ".repeat(beside)));
}

#[test]
fn the_banner_shows_the_cloud_beside_the_name() {
    let mut terminal = inline_terminal(WIDTH, 4);
    print_notes(&mut terminal, &[Note::Banner], THEME).unwrap();
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    let text_column = notes::CLOUD_ART[0].chars().count() + 4;
    let beside = " ".repeat(text_column);
    assert_eq!(
        lines[..4],
        [
            String::new(),
            format!("{beside}kumo {VERSION}"),
            format!("{beside}A soft cloud of your own"),
            format!("{beside}~/.kumo"),
        ]
    );
    for (y, row) in (1..).zip(notes::CLOUD_ART) {
        for (x, c) in (0..).zip(row.chars()) {
            let filled = buffer[(x, y)].style().bg == THEME.cloud.bg;
            assert_eq!(filled, c == '█', "cell ({x}, {y})");
        }
    }
    let x = cells(text_column);
    assert_eq!(buffer[(x, 1)].style().fg, THEME.name.fg);
    assert_eq!(buffer[(x, 1)].style().add_modifier, THEME.name.add_modifier);
    assert_eq!(buffer[(x, 3)].style().fg, THEME.value.fg);
}

#[test]
fn a_diff_note_numbers_and_colors_whole_rows() {
    let mut terminal = inline_terminal(30, 6);
    let line = |kind, number, text: &str| DiffLine {
        kind,
        number,
        text: text.to_owned(),
    };
    let diff = Note::Diff(vec![
        line(DiffKind::Remark, None, "- this Mac · + the remote"),
        line(DiffKind::Context, Some(9), "same"),
        line(DiffKind::Removed, Some(10), "mine"),
        line(DiffKind::Added, Some(10), &"x".repeat(40)),
        line(DiffKind::Gap, None, ""),
    ]);
    print_notes(&mut terminal, &[diff], THEME).unwrap();
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(
        lines[..5],
        [
            "  - this Mac · + the remote".to_owned(),
            "   9   same".to_owned(),
            "  10 - mine".to_owned(),
            format!("  10 + {}…", "x".repeat(22)),
            "   ⋮".to_owned(),
        ]
    );
    let bg = |x: u16, row: u16| buffer[(x, row)].style().bg;
    assert_eq!(bg(7, 2), THEME.removed.bg);
    assert_eq!(bg(29, 2), THEME.removed.bg, "the row is filled");
    assert_eq!(bg(29, 3), THEME.added.bg);
    assert_ne!(bg(7, 1), THEME.added.bg);
    let fg = |x: u16, row: u16| buffer[(x, row)].style().fg;
    assert_eq!(fg(2, 2), THEME.removed_mark.fg);
    assert_eq!(fg(5, 3), THEME.added_mark.fg);
    assert_eq!(fg(7, 2), Some(ratatui::style::Color::Reset));
}

#[test]
fn a_conflict_question_fits_the_live_area() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    let entry = crate::data::entry::Entry {
        path: "~/.zshrc".parse().unwrap(),
        permissions: "0600".parse().unwrap(),
        encryption: crate::data::entry::Encryption::File,
    };
    let version = crate::sync::Version {
        entry,
        bytes: b"a\n".to_vec(),
    };
    let conflict = crate::sync::Conflict {
        kind: crate::sync::ConflictKind::Home,
        mine: Some(version.clone()),
        theirs: Some(version),
    };
    app.update(Event::Worker(FromWorker::Ask(Question::Resolve(conflict))));
    let terminal = drawn(&app);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Keep which version of ~/.zshrc?");
    assert_eq!(
        lines[4],
        "r copies this Mac's file to <file>.kumo-mine if it has unsynced edits."
    );
    assert_eq!(lines[5], "m this Mac · r the remote · Esc cancel");
    let path = column(&lines[2], "~/.zshrc");
    assert_eq!(buffer[(path, 2)].style().fg, THEME.value.fg);
}

#[test]
fn notes_print_above_the_live_area() {
    let mut terminal = inline_terminal(WIDTH, 6);
    let notes = [
        Note::Heading("Sync"),
        Note::Entered {
            label: "Passphrase",
            value: "••••".to_owned(),
        },
        Note::Done("Synced.".to_owned()),
        Note::Failed("first\nsecond".to_owned()),
    ];
    print_notes(&mut terminal, &notes, THEME).unwrap();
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
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(0, 1)].style().fg, THEME.bullet.fg);
    assert_eq!(
        buffer[(column(&lines[2], "•"), 2)].style().fg,
        THEME.value.fg
    );
}

#[test]
fn a_long_note_wraps_instead_of_being_cut() {
    let mut terminal = inline_terminal(20, 8);
    let notes = [
        Note::Info("a".repeat(30)),
        Note::Info("one two three four five".to_owned()),
        Note::Detail("가나다라마바사아자차".to_owned()),
        Note::Hint("first\nsecond"),
    ];
    print_notes(&mut terminal, &notes, THEME).unwrap();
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
    let line = Line::from(vec![Span::raw("  "), Span::styled("abcdef", THEME.title)]);
    let rows = notes::wrap(line, 5);
    let texts: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["  abc", "def"]);
    assert_eq!(rows[1].spans[0].style, THEME.title);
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

use std::time::Duration;

use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode;
use ratatui::style::Color;
use ratatui::{Terminal, TerminalOptions, Viewport};

use super::*;
use crate::Error;
use crate::data::entry::Encryption;
use crate::ops::files::{FileState, Group, Refusal, Scan};
use crate::sync::{Conflict, ConflictKind, RepoStatus};
use crate::tui::Event;
use crate::tui::app::{DiffKind, DiffLine, MenuItem, Note, SettingsInfo};
use crate::tui::testing::{self, addable, done, file_row, file_rows, listing, on_menu};
use crate::tui::theme;
use crate::tui::wording::{THEMES, theme_label};
use crate::tui::worker::{FromWorker, Outcome, Question};
use crate::update::Newer;

/// The theme every test draws in.
const THEME: &Theme = &theme::DARK;

/// 2023-11-14T22:13:20Z.
const NOW: u64 = 1_700_000_000;

const WIDTH: u16 = 80;

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(NOW)
}

/// `app`'s live area drawn on a test terminal `rows` high.
fn drawn_rows(app: &App, rows: u16) -> Terminal<TestBackend> {
    drawn_at(app, WIDTH, rows)
}

/// `app` drawn on a test terminal `width` cells wide and `rows` rows tall.
fn drawn_at(app: &App, width: u16, rows: u16) -> Terminal<TestBackend> {
    let mut terminal = Terminal::new(TestBackend::new(width, rows)).unwrap();
    draw_app(&mut terminal, app);
    terminal
}

fn draw_app(terminal: &mut Terminal<TestBackend>, app: &App) {
    terminal
        .draw(|frame| {
            draw(frame, app, now(), THEME);
        })
        .unwrap();
}

/// An inline test terminal `width` cells wide and `extra_rows` rows taller than the live area,
/// which starts on its top row.
fn inline_terminal(width: u16, extra_rows: u16) -> Terminal<TestBackend> {
    let options = TerminalOptions {
        viewport: Viewport::Inline(LIVE_ROWS),
    };
    Terminal::with_options(TestBackend::new(width, LIVE_ROWS + extra_rows), options).unwrap()
}

/// The rows of `buffer` as text, without styles. The cell after a wide character is skipped.
pub(super) fn text(buffer: &Buffer) -> Vec<String> {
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
    text(drawn_rows(app, LIVE_ROWS).backend().buffer())
}

fn shows(lines: &[String], text: &str) -> bool {
    lines.iter().any(|line| line.contains(text))
}

fn status(last_sync: Option<u64>, unpushed: Option<u32>) -> RepoStatus {
    RepoStatus {
        machine_name: "Work Mac".parse().unwrap(),
        tracked: 3,
        last_sync,
        unpushed,
        remote_url: Some("https://github.com/you/.kumo.git".to_owned()),
    }
}

fn press(app: &mut App, code: KeyCode) {
    app.update(testing::key(code));
}

/// The cell where `part` starts in `line`, a row of [`text`].
fn cell_x(line: &str, part: &str) -> u16 {
    let at = line
        .find(part)
        .unwrap_or_else(|| panic!("{part} in {line}"));
    u16::try_from(Span::raw(&line[..at]).width()).unwrap()
}

#[test]
fn the_menu_shows_the_selected_description_and_the_status_line() {
    let mut app = on_menu(Some(status_of_work_mac()));
    let lines = rendered(&app);
    assert_eq!(lines.len(), usize::from(LIVE_ROWS));
    assert_eq!(lines[0], "");
    assert!(lines[1].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[2], "›  Sync    Files    Settings    Update    Quit");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4], MenuItem::Sync.description());
    assert_eq!(
        lines[5],
        "←/→ move · Enter choose · s Sync · f Files · o Settings · u Update · q Quit"
    );
    assert_eq!(lines[7], "");
    assert_eq!(
        text(drawn_at(&app, 100, LIVE_ROWS).backend().buffer())[6],
        format!("kumo {VERSION} · Work Mac · 3 files · last sync 5 min ago · 2 commits not pushed")
    );

    press(&mut app, KeyCode::Right);
    assert_eq!(rendered(&app)[4], MenuItem::Files.description());

    let mut unread = on_menu(Some(status_of_work_mac()));
    unread.update(testing::done_status_unread(Outcome::Synced(
        crate::sync::SyncOutcome::UpToDate,
    )));
    let status = rendered(&unread).swap_remove(6);
    assert_eq!(status, format!("kumo {VERSION} · status unavailable"));
    assert_eq!(
        unread.machine_name().map(ToString::to_string).as_deref(),
        Some("Mac")
    );
    unread.update(done(
        Outcome::Synced(crate::sync::SyncOutcome::UpToDate),
        Some(status_of_work_mac()),
    ));
    assert!(rendered(&unread)[6].contains(" · Work Mac · 3 files · "));
}

/// The status of `Work Mac`, synced 5 minutes before [`NOW`] with 2 commits not pushed.
fn status_of_work_mac() -> RepoStatus {
    status(Some(NOW - 300), Some(2))
}

#[test]
fn the_menu_keys_and_status_line_are_colored() {
    let terminal = drawn_rows(&on_menu(Some(status_of_work_mac())), LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    let style = |line: usize, part| buffer[(cell_x(&lines[line], part), cells(line))].style();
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
    app.update(Event::from(FromWorker::Ask(Question::Passphrase {
        retry: false,
    })));
    for c in "hunter2x".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    let lines = rendered(&app);
    assert!(!shows(&lines, "hunter2x"), "{lines:#?}");
    assert!(shows(&lines, "Passphrase › ••••••••"), "{lines:#?}");
}

/// An app asking for the machine name, prefilled with `Mac`.
fn naming() -> App {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(Error::MachineNotSet), None));
    app
}

#[test]
fn a_long_input_is_shifted_to_keep_the_cursor_visible() {
    let mut app = naming();
    for _ in 0..100 {
        press(&mut app, KeyCode::Char('x'));
    }
    press(&mut app, KeyCode::Char('y'));
    let mut terminal = drawn_rows(&app, LIVE_ROWS);
    terminal
        .backend_mut()
        .assert_cursor_position((WIDTH - 1, 2));
    let lines = text(terminal.backend().buffer());
    assert!(lines[2].ends_with("xxy"), "{lines:#?}");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4], "Written into every commit.");
}

#[test]
fn a_wide_character_cut_by_the_shift_is_shifted_out_whole() {
    let mut app = naming();
    // "Machine name › Mac" is 18 cells, so after 40 two-cell characters the cursor is at column 98
    // and a shift of 19 cells would end inside the first of them.
    for _ in 0..40 {
        press(&mut app, KeyCode::Char('가'));
    }
    let mut terminal = drawn_rows(&app, LIVE_ROWS);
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
    app.update(Event::from(FromWorker::Ask(Question::NewPassphrase)));
    for c in "abcdefghijkl".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    for code in [KeyCode::Enter, KeyCode::Char('b')] {
        press(&mut app, code);
    }
    let mut terminal = drawn_rows(&app, LIVE_ROWS);
    terminal.backend_mut().assert_cursor_position((9, 3));
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[2..4],
        [
            format!("New passphrase › {}", "•".repeat(12)),
            "Again › •".to_owned()
        ]
    );
    assert!(lines[4].starts_with('─'), "{lines:#?}");
}

#[test]
fn esc_says_clear_while_the_field_has_text_and_quit_while_it_is_empty() {
    let mut app = naming();
    assert!(shows(&rendered(&app), "Enter save · Esc clear"));
    press(&mut app, KeyCode::Esc);
    assert!(shows(&rendered(&app), "Enter save · Esc quit"));

    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::NoDataRepo, None));
    press(&mut app, KeyCode::Enter);
    let lines = rendered(&app);
    assert!(
        shows(&lines, "Tab next field · Enter continue · Esc quit"),
        "{lines:#?}"
    );
    press(&mut app, KeyCode::Tab);
    let lines = rendered(&app);
    assert!(
        shows(&lines, "Tab next field · Enter continue · Esc clear"),
        "{lines:#?}"
    );
}

#[test]
fn busy_shows_its_label_and_stopped_shows_its_keys() {
    let mut app = testing::app("Mac");
    app.start();
    let lines = rendered(&app);
    assert_eq!(lines[2], "Opening the data repository…");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4..6], ["", ""]);

    app.update(done(Outcome::Failed(Error::PushRejected), None));
    let lines = rendered(&app);
    assert_eq!(lines[2], "");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[4..6], ["", "r try again · q quit"]);

    press(&mut app, KeyCode::Char('r'));
    let unsupported = Error::UnsupportedFormat { found: 9 };
    app.update(done(Outcome::Failed(unsupported), None));
    assert_eq!(rendered(&app)[5], "r try again · u update · q quit");
}

#[test]
fn the_question_about_the_files_of_the_remote_does_not_offer_enter() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    let files = vec!["README".to_owned()];
    app.update(Event::from(FromWorker::Ask(Question::RemoveFiles(files))));
    let lines = rendered(&app);
    assert_eq!(lines[2], "Remove these files and set up kumo? (y/n)");
    assert_eq!(lines[5], "y remove and set up · n/Esc cancel");
}

/// An app that has opened its data repository after the last check found version 9.1.2701010.
fn with_newer(ask: bool) -> App {
    let version = "9.1.2701010".parse().unwrap();
    let mut app = testing::app("Mac").with_newer(Some(Newer { version, ask }));
    app.start();
    let opened = Outcome::Opened {
        merge_undone: false,
    };
    app.update(done(opened, Some(status_of_work_mac())));
    app
}

#[test]
fn the_question_about_a_newer_version_fits_the_live_area() {
    let lines = rendered(&with_newer(true));
    assert_eq!(lines[2], "kumo 9.1.2701010 is available. Update now?");
    assert_eq!(
        lines[4..6],
        [
            "x skips it until the next major or minor version.",
            "u update · l later · x skip this version"
        ]
    );
}

#[test]
fn the_status_line_tells_of_an_update_and_is_cut_with_an_ellipsis() {
    let terminal = drawn_at(&with_newer(false), 120, LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let line = text(buffer).swap_remove(6);
    assert!(
        line.starts_with(&format!(
            "kumo {VERSION} · update available · Work Mac · 3 files"
        )),
        "{line}"
    );
    assert!(line.ends_with("2 commits not pushed"), "{line}");
    let at = cell_x(&line, "update available");
    assert_eq!(buffer[(at, 6)].style().fg, THEME.pending.fg);

    let line = rendered(&with_newer(false)).swap_remove(6);
    assert!(line.ends_with('…'), "{line}");
    assert_eq!(super::text_cells(&line), usize::from(WIDTH));
}

#[test]
fn the_install_command_stays_on_one_row_of_eighty_cells() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('u'));
    app.take_notes();
    app.update(done(Outcome::Failed(Error::RateLimited), None));
    let command = app.take_notes().pop().unwrap();
    let lines = notes::lines(&command, THEME);
    assert_eq!(lines.len(), 1);
    assert!(super::line_cells(&lines[0]) <= usize::from(WIDTH));
}

#[test]
fn a_forced_quit_is_offered_while_the_network_is_used_until_ctrl_c() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    let keys = |app: &App| rendered(app).swap_remove(5);
    assert_eq!(keys(&app), "");
    app.update(Event::Network(true));
    assert_eq!(keys(&app), "Ctrl-C twice to quit now");
    app.update(Event::Network(false));
    assert_eq!(keys(&app), "");
    app.update(Event::Network(true));
    app.update(testing::ctrl('c'));
    assert_eq!(keys(&app), "");
}

#[test]
fn the_banner_is_cut_instead_of_wrapped() {
    let beside = notes::CLOUD_ART[0].chars().count() + 4;
    let mut terminal = inline_terminal(cells(beside + 6), 4);
    print_notes(&mut terminal, &[Note::Banner], THEME, LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2], format!("{}A soft", " ".repeat(beside)));
    assert_eq!(lines[3], format!("{}~/.kum", " ".repeat(beside)));
}

#[test]
fn the_banner_shows_the_cloud_beside_the_name() {
    let mut terminal = inline_terminal(WIDTH, 4);
    print_notes(&mut terminal, &[Note::Banner], THEME, LIVE_ROWS).unwrap();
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
    print_notes(&mut terminal, &[diff], THEME, LIVE_ROWS).unwrap();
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
    let conflict = testing::conflict(ConflictKind::Home, Some(b"a\n"), Some(b"a\n"));
    app.update(Event::from(FromWorker::Ask(Question::Choose(conflict))));
    let terminal = drawn_rows(&app, LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Keep which version of ~/.zshrc?");
    assert_eq!(lines[4], "r backs up this Mac's file if it replaces it.");
    assert_eq!(lines[5], "m this Mac · r the synced version · Esc cancel");
    let path = cell_x(&lines[2], "~/.zshrc");
    assert_eq!(buffer[(path, 2)].style().fg, THEME.value.fg);
}

#[test]
fn a_repository_conflict_question_names_the_remote() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    let conflict = testing::conflict(ConflictKind::Repository, Some(b"a\n"), Some(b"b\n"));
    app.update(Event::from(FromWorker::Ask(Question::Choose(conflict))));
    let terminal = drawn_rows(&app, LIVE_ROWS);
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2], "Keep which version of ~/.zshrc?");
    assert_eq!(lines[4], "r backs up this Mac's file if it replaces it.");
    assert_eq!(lines[5], "m this Mac · r the remote · Esc cancel");
}

#[test]
fn a_conflict_on_the_first_sync_of_a_file_says_so() {
    let mut app = on_menu(None);
    press(&mut app, KeyCode::Char('s'));
    let conflict = Conflict {
        first_sync: true,
        ..testing::conflict(ConflictKind::Home, Some(b"a\n"), Some(b"b\n"))
    };
    app.update(Event::from(FromWorker::Ask(Question::Choose(conflict))));
    let terminal = drawn_rows(&app, LIVE_ROWS);
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[4],
        "First sync of this file on this Mac; r backs up its content."
    );
    assert_eq!(lines[5], "m this Mac · r the synced version · Esc cancel");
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
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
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
        buffer[(cell_x(&lines[2], "•"), 2)].style().fg,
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
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[..8],
        [
            format!("  {}", "a".repeat(18)),
            format!("  {}", "a".repeat(12)),
            "  one two three four".to_owned(),
            "  five".to_owned(),
            "    가나다라마바사아".to_owned(),
            "    자차".to_owned(),
            "  first".to_owned(),
            "  second".to_owned(),
        ]
    );
}

#[test]
fn wrapping_keeps_styles_and_skips_rows_of_spaces() {
    let line = Line::from(vec![Span::raw("  "), Span::styled("abcdef", THEME.title)]);
    let rows = notes::wrap(line.clone(), 5, 0);
    let texts: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["  abc", "def"]);
    assert_eq!(rows[1].spans[0].style, THEME.title);
    let hung = notes::wrap(line.clone(), 5, 2);
    let texts: Vec<String> = hung.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["  abc", "  def"]);
    assert_eq!(hung[1].spans[1].style, THEME.title);
    let too_narrow = notes::wrap(line, 3, 2);
    let texts: Vec<String> = too_narrow.iter().map(ToString::to_string).collect();
    assert_eq!(texts, ["  a", "bcd", "ef"]);
    let wrapped = |text: &str, width, hang| -> Vec<String> {
        notes::wrap(Line::raw(text.to_owned()), width, hang)
            .iter()
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(wrapped("  abcd", 5, 0), ["abcd"]);
    assert_eq!(wrapped("    abc        ", 10, 4), ["    abc   "]);
    assert_eq!(wrapped("abc  d", 3, 0), ["abc", "d"]);
    for row in notes::wrap(Line::raw("ab❤ \u{fe0f}"), 3, 0) {
        assert!(super::line_cells(&row) <= 3, "{row:?}");
    }
    assert_eq!(wrapped("      abcdef", 10, 4), ["    abcdef"]);
}

#[test]
fn notes_with_a_mark_hang_four_cells_and_others_two() {
    let mut terminal = inline_terminal(12, 12);
    let notes = [
        Note::Done("aaaa bbbb cccc".to_owned()),
        Note::Failed("aaaa bbbb cccc".to_owned()),
        Note::Warning("aaaa bbbb cccc".to_owned()),
        Note::Hint("aaaa bbbb cccc dddd"),
    ];
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[..8],
        [
            "  ✓ aaaa",
            "    bbbb",
            "    cccc",
            "  ✗ aaaa",
            "    bbbb",
            "    cccc",
            "  ! aaaa",
            "    bbbb",
        ]
    );
}

#[test]
fn keys_that_do_not_fit_are_left_out_whole() {
    let keys = [("a", "one"), ("b", "two"), ("c", "three")];
    let line = |width| super::keys_line(&keys, width, THEME).to_string();
    assert_eq!(line(40), "a one · b two · c three");
    assert_eq!(line(22), "a one · b two · …");
    assert_eq!(line(10), "a one · …");
    assert_eq!(line(4), "a o…");
}

#[test]
fn the_menu_on_a_narrow_terminal_ends_its_keys_with_an_ellipsis() {
    let app = on_menu(None);
    let lines = text(drawn_at(&app, 60, LIVE_ROWS).backend().buffer());
    assert!(
        lines.iter().any(|line| line.ends_with(" · …")),
        "{lines:#?}"
    );
}

#[test]
fn a_description_wider_than_the_terminal_is_cut_with_an_ellipsis() {
    let mut page = super::Page::default();
    page.description("Written into every commit this Mac makes, and longer than the row.");
    let mut terminal = Terminal::new(TestBackend::new(30, 4)).unwrap();
    terminal
        .draw(|frame| {
            page.render(frame, frame.area(), THEME);
        })
        .unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[2], "Written into every commit thi…");
}

#[test]
fn wrapping_and_cutting_count_the_cells_of_graphemes() {
    let emoji = "❤\u{fe0f}";
    let rows = notes::wrap(Line::raw(format!("ab{emoji}{emoji}")), 4, 0);
    let texts: Vec<String> = rows.iter().map(ToString::to_string).collect();
    assert_eq!(texts, [format!("ab{emoji}"), emoji.to_owned()]);
    let cut = super::cut(Line::raw(format!("ab{emoji}{emoji}")), 4);
    assert_eq!(cut.to_string(), "ab …");
    assert_eq!(super::line_cells(&cut), 4);
    assert_eq!(super::line_cells(&Line::raw("لا")), 2);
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

fn tracked(id: &str, encryption: Encryption) -> FileState {
    FileState::Tracked {
        id: id.parse().unwrap(),
        encryption,
    }
}

#[test]
fn the_files_list_shows_groups_marks_and_what_applying_does() {
    let mut app = listing(file_rows());
    for code in [
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Char('e'),
        KeyCode::Down,
        KeyCode::Enter,
    ] {
        press(&mut app, code);
    }
    assert_eq!(live_rows(app.screen()), FILES_LIVE_ROWS);
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "  Shell");
    assert!(lines[3].starts_with("   [x] ~/.zshrc  "), "{lines:#?}");
    assert!(lines[3].ends_with("− stop tracking"), "{lines:#?}");
    assert_eq!(lines[4], "  Git");
    assert!(lines[5].starts_with(" › [x] ~/.gitconfig"), "{lines:#?}");
    assert!(
        lines[5].ends_with("+ add  not encrypted  ! secrets"),
        "{lines:#?}"
    );
    assert!(lines[7].ends_with("not found"), "{lines:#?}");
    assert_eq!(lines[8], "");
    assert_eq!(lines[9], "   + Add another path…");
    assert!(lines[14].starts_with('─'), "{lines:#?}");
    assert_eq!(
        lines[15],
        "↑/↓ move · Space mark · e encryption · Enter apply · Esc back"
    );

    let style = |line: usize, part| buffer[(cell_x(&lines[line], part), cells(line))].style();
    assert_eq!(style(3, "− stop").fg, THEME.removed_mark.fg);
    assert_eq!(style(5, "+ add").fg, THEME.added_mark.fg);
    assert_eq!(style(5, "not encrypted").fg, THEME.pending.fg);
    assert_eq!(style(5, "! secrets").fg, THEME.warning.fg);
    assert_eq!(lines[6], "  Other");
    assert_eq!(style(7, "~/.nope").fg, THEME.dimmed.fg);
    assert_eq!(style(2, "Shell").add_modifier, THEME.title.add_modifier);
}

#[test]
fn the_keys_are_those_that_do_something_where_the_cursor_is() {
    let mut app = listing(file_rows());
    let keys =
        |app: &App| text(drawn_rows(app, FILES_LIVE_ROWS).backend().buffer()).swap_remove(15);
    assert_eq!(
        keys(&app),
        "↑/↓ move · Space mark · e encryption · Esc back",
        "a tracked file"
    );
    press(&mut app, KeyCode::Char(' '));
    assert_eq!(keys(&app), "↑/↓ move · Space mark · Enter apply · Esc back");
    press(&mut app, KeyCode::Down);
    assert_eq!(
        keys(&app),
        "↑/↓ move · Space mark · Enter apply · Esc back",
        "a file to add while a file is marked"
    );
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Up);
    assert_eq!(
        keys(&app),
        "↑/↓ move · Space mark · Enter apply · Esc back",
        "a tracked file while another file is marked"
    );
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(
        keys(&app),
        "↑/↓ move · Enter apply · Esc back",
        "a missing file"
    );
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(keys(&app), "↑/↓ move · Esc back");
    press(&mut app, KeyCode::Down);
    assert_eq!(keys(&app), "↑/↓ move · Enter type a path · Esc back");

    press(&mut app, KeyCode::Enter);
    for c in ".a".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    press(&mut app, KeyCode::Enter);
    assert_eq!(
        keys(&app),
        "Reading your files…",
        "while a typed path is looked up"
    );
}

#[test]
fn a_long_list_scrolls_to_keep_the_cursor_shown() {
    let rows = (0..20)
        .map(|n| file_row(&format!(".f{n:02}"), Group::Other, addable(&[])))
        .collect();
    let mut app = listing(rows);
    press(&mut app, KeyCode::End);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[13], " › + Add another path…", "{lines:#?}");
    assert_ne!(lines[2], "  Other");
    press(&mut app, KeyCode::Up);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert!(
        lines[11].starts_with(" › [ ] ~/.f19"),
        "the cursor moves: {lines:#?}"
    );
    assert_eq!(lines[12], "");
    assert_eq!(lines[13], "   + Add another path…");
    press(&mut app, KeyCode::Home);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[2], "  Other");
    assert!(lines[3].starts_with(" › [ ] ~/.f00"), "{lines:#?}");

    press(&mut app, KeyCode::End);
    let lines = text(drawn_rows(&app, 10).backend().buffer());
    assert_eq!(
        lines[5], " › + Add another path…",
        "a short terminal: {lines:#?}"
    );
}

#[test]
fn the_path_field_takes_the_add_path_line() {
    let mut app = listing(file_rows());
    press(&mut app, KeyCode::End);
    press(&mut app, KeyCode::Enter);
    let mut terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[9], "Path › ~/");
    assert_eq!(lines[15], "Enter add · Esc cancel");
    terminal.backend_mut().assert_cursor_position((9, 9));
}

/// `~/.env` of [`testing::env_file`] and a `~/.gitconfig` that is not a dotenv file, both marked,
/// with the cursor on `~/.env`.
fn env_listing() -> App {
    let rows = vec![
        file_row(".gitconfig", Group::Git, addable(&["token"])),
        file_row(".env", Group::Other, testing::env_file()),
    ];
    let mut app = listing(rows);
    for code in [KeyCode::Char(' '), KeyCode::Down, KeyCode::Char(' ')] {
        press(&mut app, code);
    }
    app
}

/// Opens the value picker of the file under the cursor.
fn open_picker(app: &mut App) {
    for code in [KeyCode::Char('e'), KeyCode::Down, KeyCode::Enter] {
        press(app, code);
    }
}

#[test]
fn the_encryption_menu_takes_the_list_lines() {
    let mut app = env_listing();
    press(&mut app, KeyCode::Char('e'));
    assert_eq!(live_rows(app.screen()), FILES_LIVE_ROWS);
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Encryption of ~/.env");
    assert_eq!(lines[3], " › Encrypted          the whole file");
    assert_eq!(lines[4], "   Values encrypted   only the values you choose");
    assert_eq!(
        lines[5],
        "   Not encrypted      anyone who can read the remote can read it"
    );
    assert!(lines[6..14].iter().all(String::is_empty), "{lines:#?}");
    assert!(lines[14].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[15], "↑/↓ move · Enter choose · Esc back");
    assert_eq!(
        buffer[(0, 2)].style().add_modifier,
        THEME.title.add_modifier
    );
    assert_ne!(buffer[(3, 4)].style().fg, THEME.dimmed.fg);

    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Char('e'));
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Encryption of ~/.gitconfig");
    assert_eq!(
        lines[4],
        "   Values encrypted   only for files of NAME=value lines"
    );
    assert_eq!(buffer[(3, 4)].style().fg, THEME.dimmed.fg);
    assert_eq!(
        buffer[(cell_x(&lines[4], "only"), 4)].style().fg,
        THEME.dimmed.fg
    );
}

#[test]
fn the_value_picker_marks_names_that_look_secret_and_dims_unclosed_quotes() {
    let mut app = env_listing();
    open_picker(&mut app);
    assert_eq!(live_rows(app.screen()), FILES_LIVE_ROWS);
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Values to encrypt in ~/.env");
    assert_eq!(lines[3], " › [ ] PORT");
    assert_eq!(lines[4], "   [x] API_TOKEN  looks secret");
    assert_eq!(lines[5], "   [x] DB_URL     looks secret");
    assert_eq!(lines[6], "   [ ] NOTE       unclosed quote");
    assert_eq!(lines[15], "↑/↓ move · Space mark · Enter done · Esc back");
    let fg = |line: usize, part| buffer[(cell_x(&lines[line], part), cells(line))].style().fg;
    assert_eq!(fg(4, "looks secret"), THEME.warning.fg);
    assert_eq!(fg(6, "NOTE"), THEME.dimmed.fg);
    assert_eq!(fg(6, "unclosed quote"), THEME.dimmed.fg);
    assert_ne!(fg(3, "PORT"), THEME.dimmed.fg);

    for code in [
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Down,
        KeyCode::Char(' '),
    ] {
        press(&mut app, code);
    }
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[5], " › [ ] DB_URL     looks secret");
    assert_eq!(
        lines[15], "↑/↓ move · Space mark · Esc back",
        "nothing checked"
    );
}

#[test]
fn the_value_picker_names_a_trailing_backslash() {
    let scan = Scan::of(b"API_TOKEN=x\\\nPORT=1\n");
    let mut app = listing(vec![file_row(
        ".env",
        Group::Other,
        FileState::Addable(scan),
    )]);
    press(&mut app, KeyCode::Char(' '));
    open_picker(&mut app);
    press(&mut app, KeyCode::Char(' '));
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[3], " › [ ] API_TOKEN  ends with a backslash");
    assert_eq!(
        buffer[(cell_x(&lines[3], "ends"), 3)].style().fg,
        THEME.dimmed.fg
    );
}

#[test]
fn the_value_picker_scrolls_to_keep_the_cursor_shown() {
    let mut app = listing(vec![file_row(
        ".env",
        Group::Other,
        testing::numbered_dotenv(20),
    )]);
    press(&mut app, KeyCode::Char(' '));
    open_picker(&mut app);
    for _ in 0..19 {
        press(&mut app, KeyCode::Down);
    }
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[2], "Values to encrypt in ~/.env");
    assert_eq!(lines[3], "   [ ] V09");
    assert_eq!(lines[13], " › [ ] V19", "{lines:#?}");
    let lines = text(drawn_rows(&app, 10).backend().buffer());
    assert_eq!(lines[2], "Values to encrypt in ~/.env");
    assert_eq!(lines[5], " › [ ] V19", "a short terminal: {lines:#?}");
}

#[test]
fn the_list_line_counts_the_values_encrypted() {
    let mut app = env_listing();
    open_picker(&mut app);
    press(&mut app, KeyCode::Enter);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert!(
        lines[5].ends_with("+ add  2 values encrypted"),
        "{lines:#?}"
    );
    for code in [
        KeyCode::Char('e'),
        KeyCode::Enter,
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Char(' '),
        KeyCode::Enter,
    ] {
        press(&mut app, code);
    }
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert!(
        lines[5].ends_with("+ add  1 value encrypted  ! secrets"),
        "{lines:#?}"
    );
    let fg = |part| buffer[(cell_x(&lines[5], part), 5)].style().fg;
    assert_eq!(fg("1 value"), THEME.text.fg);
    assert_eq!(fg("! secrets"), THEME.warning.fg);

    let rows = vec![file_row(
        ".env",
        Group::Other,
        tracked("000000000001", testing::values(&["A", "B"])),
    )];
    let lines = text(
        drawn_rows(&listing(rows), FILES_LIVE_ROWS)
            .backend()
            .buffer(),
    );
    assert!(
        lines[3].ends_with("tracked  2 values encrypted"),
        "{lines:#?}"
    );
}

#[test]
fn a_private_key_left_by_values_marks_secrets() {
    let state = testing::private_key_dotenv(&[("KEY", false, false)]);
    let mut app = listing(vec![file_row(".env", Group::Other, state)]);
    press(&mut app, KeyCode::Char(' '));
    open_picker(&mut app);
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert!(
        lines[3].ends_with("+ add  1 value encrypted  ! secrets"),
        "{lines:#?}"
    );
}

#[test]
fn a_commented_out_value_of_an_encrypted_name_marks_secrets() {
    for (text_of_file, marked) in [
        (&b"PORT=1\n#PORT=2\n"[..], true),
        (b"PORT=1\n#HOST=2\n", false),
    ] {
        let state = FileState::Addable(crate::ops::files::Scan::of(text_of_file));
        let mut app = listing(vec![file_row(".env", Group::Other, state)]);
        press(&mut app, KeyCode::Char(' '));
        open_picker(&mut app);
        press(&mut app, KeyCode::Char(' '));
        press(&mut app, KeyCode::Enter);
        let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
        assert!(lines[3].contains("+ add  1 value encrypted"), "{lines:#?}");
        assert_eq!(lines[3].ends_with("! secrets"), marked, "{lines:#?}");
    }
}

#[test]
fn a_path_in_the_list_shows_direction_marks_as_question_marks() {
    let app = listing(vec![file_row(
        "a\u{202e}b",
        Group::Other,
        FileState::Missing,
    )]);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert!(
        lines.iter().any(|line| line.contains("~/a?b")),
        "{lines:#?}"
    );
}

#[test]
fn a_path_whose_graphemes_are_wider_than_its_text_is_not_cut() {
    let app = listing(vec![file_row("لا", Group::Other, FileState::Missing)]);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert!(
        lines.iter().any(|line| line.contains("~/لا  not found")),
        "{lines:#?}"
    );
}

#[test]
fn nothing_panics_on_a_short_terminal() {
    let menu = on_menu(None);
    let list = listing(file_rows());
    let mut path_field = listing(file_rows());
    press(&mut path_field, KeyCode::End);
    press(&mut path_field, KeyCode::Enter);
    let mut encryption_menu = env_listing();
    press(&mut encryption_menu, KeyCode::Char('e'));
    let mut picker = env_listing();
    open_picker(&mut picker);
    let theme_picker = picking_theme();
    let settings = in_settings();
    let mut renaming = in_settings();
    press(&mut renaming, KeyCode::Enter);
    let mut settings_theme = in_settings();
    press(&mut settings_theme, KeyCode::Down);
    press(&mut settings_theme, KeyCode::Enter);
    for rows in 1..=8 {
        for app in [
            &menu,
            &list,
            &path_field,
            &encryption_menu,
            &picker,
            &theme_picker,
            &settings,
            &renaming,
            &settings_theme,
        ] {
            drawn_rows(app, rows);
        }
    }
    assert_eq!(
        text(drawn_rows(&menu, 6).backend().buffer())[2],
        "›  Sync    Files    Settings    Update    Quit"
    );
}

#[test]
fn a_long_path_is_cut_at_its_start_and_keeps_the_status_column() {
    let long = ".config/some/deeply/nested/folder/with/a/long/name.conf";
    let mut rows = file_rows();
    rows.push(file_row(
        long,
        Group::Other,
        tracked("000000000002", Encryption::File),
    ));
    let list = listing(rows);
    let lines = text(drawn_rows(&list, FILES_LIVE_ROWS).backend().buffer());
    let row = lines.iter().find(|l| l.contains("name.conf")).unwrap();
    assert!(row.starts_with("   [ ] …"), "{row}");
    assert_eq!(cell_x(row, "tracked"), 45);
    assert_eq!(cell_x(&lines[3], "tracked"), 45);

    let rows = vec![
        file_row(
            ".zshrc",
            Group::Shell,
            tracked("000000000001", Encryption::File),
        ),
        file_row(
            "日本.txt",
            Group::Other,
            tracked("000000000002", Encryption::None),
        ),
    ];
    let lines = text(
        drawn_rows(&listing(rows), FILES_LIVE_ROWS)
            .backend()
            .buffer(),
    );
    assert_eq!(cell_x(&lines[3], "tracked"), cell_x(&lines[5], "tracked"));
    assert!(lines[5].ends_with("tracked  not encrypted"), "{lines:#?}");
}

#[test]
fn files_that_cannot_be_marked_are_dimmed_with_why() {
    let rows = vec![
        file_row(
            ".zshrc",
            Group::Shell,
            tracked("000000000001", Encryption::File),
        ),
        file_row(
            ".a",
            Group::Other,
            FileState::SameFileAs("~/.zshrc".parse().unwrap()),
        ),
        file_row(
            ".b",
            Group::Other,
            FileState::Refused(Refusal::TooLarge { limit: 1 }),
        ),
        file_row(".c", Group::Other, FileState::Refused(Refusal::InRoot)),
    ];
    let terminal = drawn_rows(&listing(rows), FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert!(lines[5].ends_with("same file as ~/.zshrc"), "{lines:#?}");
    assert!(
        lines[6].ends_with("cannot be added: too large"),
        "{lines:#?}"
    );
    assert!(
        lines[7].ends_with("cannot be added: in ~/.kumo"),
        "{lines:#?}"
    );
    let fg = |line: usize, part| buffer[(cell_x(&lines[line], part), cells(line))].style().fg;
    assert_eq!(fg(5, "~/.a"), THEME.dimmed.fg);
    assert_eq!(fg(6, "too large"), THEME.dimmed.fg);
    assert_ne!(fg(3, "~/.zshrc"), THEME.dimmed.fg);
}

#[test]
fn switching_heights_clears_what_was_drawn() {
    let mut terminal = inline_terminal(WIDTH, 20);
    let notes: Vec<Note> = (0..20).map(|n| Note::Info(format!("n{n:02}"))).collect();
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
    draw_app(&mut terminal, &on_menu(None));
    set_live_rows(&mut terminal, FILES_LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert!(lines[10..].iter().all(String::is_empty), "{lines:#?}");

    draw_app(&mut terminal, &listing(file_rows()));
    set_live_rows(&mut terminal, LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert!(lines[10..].iter().all(String::is_empty), "{lines:#?}");
}

#[test]
fn clearing_the_live_rows_keeps_the_notes_and_leaves_the_cursor_on_the_top_row() {
    let mut terminal = inline_terminal(WIDTH, 6);
    let note = Note::Info("n0".to_owned());
    print_notes(&mut terminal, &[note], THEME, LIVE_ROWS).unwrap();
    draw_app(&mut terminal, &on_menu(None));
    clear_live_rows(&mut terminal).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[0], "  n0");
    assert!(lines[1..].iter().all(String::is_empty), "{lines:#?}");
    terminal.backend_mut().assert_cursor_position((0, 1));
}

#[test]
fn the_list_takes_a_terminal_shorter_than_its_rows() {
    let options = TerminalOptions {
        viewport: Viewport::Inline(LIVE_ROWS),
    };
    let mut terminal = Terminal::with_options(TestBackend::new(WIDTH, 10), options).unwrap();
    set_live_rows(&mut terminal, FILES_LIVE_ROWS).unwrap();
    assert_eq!(terminal.get_frame().area(), Rect::new(0, 0, WIDTH, 10));
    draw_app(&mut terminal, &listing(file_rows()));
    assert_eq!(text(terminal.backend().buffer())[2], "  Shell");
}

#[test]
fn the_question_before_applying_fits_the_live_area() {
    let mut app = listing(file_rows());
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::Enter);
    assert_eq!(live_rows(app.screen()), LIVE_ROWS);
    let lines = rendered(&app);
    assert_eq!(lines[2], "Apply these changes? (y/n)");
    assert_eq!(lines[5], "y/Enter apply · n/Esc back");
}

#[test]
fn the_encryption_menu_of_a_tracked_file_marks_its_encryption_now() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    press(&mut app, KeyCode::Char('e'));
    let terminal = drawn_rows(&app, FILES_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Encryption of ~/.env");
    assert_eq!(lines[3], " › Encrypted          the whole file  now");
    assert_eq!(lines[4], "   Values encrypted   only the values you choose");
    assert_eq!(
        lines[5],
        "   Not encrypted      anyone who can read the remote can read it"
    );
    assert_ne!(buffer[(3, 4)].style().fg, THEME.dimmed.fg);
    assert_eq!(
        buffer[(cell_x(&lines[3], "now"), 3)].style().fg,
        THEME.value.fg
    );

    let mut app = testing::listing_tracked_env(testing::values(&["A"]));
    press(&mut app, KeyCode::Char('e'));
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[3], "   Encrypted          the whole file");
    assert_eq!(
        lines[4],
        " › Values encrypted   only the values you choose  now"
    );
}

#[test]
fn the_values_of_a_tracked_file_are_chosen_in_the_picker_over_the_list() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    for code in [KeyCode::Char('e'), KeyCode::Down, KeyCode::Enter] {
        press(&mut app, code);
    }
    let inspection = testing::env_inspection(Encryption::File);
    app.update(done(Outcome::Inspected(inspection), None));
    assert!(matches!(app.screen(), Screen::ChooseValues(_)));
    assert_eq!(live_rows(app.screen()), FILES_LIVE_ROWS);
    let lines = text(drawn_rows(&app, FILES_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[2], "Values to encrypt in ~/.env");
    assert_eq!(lines[3], " › [ ] PORT");
    assert_eq!(lines[4], "   [x] API_TOKEN  looks secret");
    assert_eq!(lines[5], "   [x] DB_URL     looks secret");
    assert_eq!(lines[6], "   [ ] NOTE       unclosed quote");
    assert!(lines[14].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[15], "↑/↓ move · Space mark · Enter done · Esc back");
    for rows in 1..=8 {
        drawn_rows(&app, rows);
    }
}

#[test]
fn the_question_before_changing_the_encryption_fits_the_live_area() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    for code in [
        KeyCode::Char('e'),
        KeyCode::Down,
        KeyCode::Down,
        KeyCode::Enter,
    ] {
        press(&mut app, code);
    }
    let inspection = testing::env_inspection(Encryption::File);
    app.update(done(Outcome::Inspected(inspection), None));
    assert_eq!(live_rows(app.screen()), LIVE_ROWS);
    let terminal = drawn_rows(&app, LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[2], "Change the encryption of this file? (y/n)");
    assert!(lines[3].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[5], "y/Enter change · n/Esc back");
    assert_eq!(
        buffer[(0, 2)].style().add_modifier,
        THEME.title.add_modifier
    );
    for rows in 1..=8 {
        drawn_rows(&app, rows);
    }
}

#[test]
fn a_taller_live_area_scrolls_the_notes_up_and_a_shorter_one_keeps_its_top() {
    let mut terminal = inline_terminal(WIDTH, 20);
    let notes: Vec<Note> = (0..20).map(|n| Note::Info(format!("n{n:02}"))).collect();
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
    assert_eq!(terminal.get_frame().area().y, 20);

    set_live_rows(&mut terminal, FILES_LIVE_ROWS).unwrap();
    let area = terminal.get_frame().area();
    assert_eq!((area.y, area.height), (10, FILES_LIVE_ROWS));
    let lines = text(terminal.backend().buffer());
    assert_eq!(
        lines[..10],
        [
            "  n10", "  n11", "  n12", "  n13", "  n14", "  n15", "  n16", "  n17", "  n18",
            "  n19"
        ]
    );
    assert!(lines[10..].iter().all(String::is_empty), "{lines:#?}");
    let scrolled = text(terminal.backend().scrollback());
    assert_eq!(scrolled[scrolled.len() - 10..][0], "  n00", "{scrolled:#?}");

    set_live_rows(&mut terminal, LIVE_ROWS).unwrap();
    assert_eq!(terminal.get_frame().area().y, 10);
    let note = Note::Info("n20".to_owned());
    print_notes(&mut terminal, &[note], THEME, LIVE_ROWS).unwrap();
    let lines = text(terminal.backend().buffer());
    assert_eq!(lines[9..11], ["  n19", "  n20"]);
    assert_eq!(terminal.get_frame().area().y, 11);
}

#[test]
fn printing_no_notes_leaves_the_live_area() {
    let mut terminal = inline_terminal(WIDTH, 2);
    draw_app(&mut terminal, &on_menu(None));
    let before = terminal.backend().buffer().clone();
    print_notes(&mut terminal, &[], THEME, LIVE_ROWS).unwrap();
    assert_eq!(terminal.backend().buffer(), &before);
}

#[test]
fn more_notes_than_rows_scroll_off_in_order() {
    let mut terminal = inline_terminal(WIDTH, 2);
    draw_app(&mut terminal, &on_menu(None));
    let names: Vec<String> = (0..30).map(|n| format!("  n{n:02}")).collect();
    let notes: Vec<Note> = names
        .iter()
        .map(|n| Note::Info(n[2..].to_owned()))
        .collect();
    print_notes(&mut terminal, &notes, THEME, LIVE_ROWS).unwrap();
    assert_eq!(terminal.get_frame().area().y, 2);
    let mut lines = text(terminal.backend().scrollback());
    lines.extend(text(terminal.backend().buffer()));
    assert_eq!(lines[..30], names);
    assert!(lines[30..].iter().all(String::is_empty), "{lines:#?}");
}

/// An app on the theme picker of the first run, its cursor on the default theme.
fn picking_theme() -> App {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::NoDataRepo, None));
    app
}

/// Whether a drawn cell has the colors and modifiers of `expected`, a theme style that may leave
/// a color unset.
fn drawn_as(cell: Style, expected: Style) -> bool {
    let color = |c: Option<Color>| c.unwrap_or(Color::Reset);
    color(cell.fg) == color(expected.fg)
        && color(cell.bg) == color(expected.bg)
        && cell.add_modifier == expected.add_modifier
}

#[test]
fn only_the_first_run_shows_not_set_up() {
    let shows_status = |app: &App, status: &str| {
        let lines = text(drawn_rows(app, live_rows(app.screen())).backend().buffer());
        let line = format!("kumo {VERSION} · {status}");
        assert!(lines.contains(&line), "{lines:#?}");
    };
    let mut app = picking_theme();
    shows_status(&app, "not set up");
    press(&mut app, KeyCode::Enter);
    shows_status(&app, "not set up");
    app.update(testing::paste("/tmp/remote.git"));
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.screen(), Screen::Busy(_)));
    shows_status(&app, "not set up");
    let files = vec!["README.md".to_owned()];
    app.update(Event::from(FromWorker::Ask(Question::RemoveFiles(files))));
    assert!(matches!(app.screen(), Screen::Ask(_)));
    shows_status(&app, "not set up");

    let mut app = testing::app("Mac");
    app.start();
    shows_status(&app, "data repository not open");
    let locked = Error::Locked {
        path: "/h/.kumo/lock".into(),
    };
    app.update(done(Outcome::Failed(locked), None));
    assert!(matches!(app.screen(), Screen::Stopped { .. }));
    shows_status(&app, "data repository not open");
    press(&mut app, KeyCode::Char('r'));
    assert!(matches!(app.screen(), Screen::Busy(_)));
    shows_status(&app, "data repository not open");
    app.update(done(Outcome::Failed(Error::MachineNotSet), None));
    assert!(matches!(app.screen(), Screen::NameMachine(_)));
    shows_status(&app, "data repository not open");
}

#[test]
fn the_theme_picker_shows_each_theme_in_its_own_colors() {
    let app = picking_theme();
    let terminal = drawn_rows(&app, live_rows(app.screen()));
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines.len(), 11, "{lines:#?}");
    assert_eq!(lines[2], "Theme");
    assert_eq!(
        lines[3],
        "   Dark       12 + added  12 - removed  text  dimmed"
    );
    assert_eq!(
        lines[4],
        "   Light      12 + added  12 - removed  text  dimmed"
    );
    assert_eq!(
        lines[5],
        " › Terminal   12 + added  12 - removed  text  dimmed"
    );
    assert!(lines[6].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[7], "Your terminal's own colors.");
    assert_eq!(lines[8], "↑/↓ move · Enter select · Esc quit");
    assert_eq!(lines[9], format!("kumo {VERSION} · not set up"));
    assert_eq!(lines[10], "");
    for word in ["choose", "Path", "changes"] {
        assert!(!shows(&lines, word), "{word}: {lines:#?}");
    }

    let style = |y: usize, part| buffer[(cell_x(&lines[y], part), cells(y))].style();
    for (y, choice) in (3..).zip(THEMES) {
        let own = theme::of(choice);
        let line = &lines[y];
        let dimmed = " dimmed ";
        let cloud_x = cell_x(line, dimmed.trim_end()) + u16::try_from(dimmed.len()).unwrap();
        let cloud = buffer[(cloud_x, cells(y))].style();
        assert!(drawn_as(
            style(y, "+ added"),
            own.added_mark.patch(own.added)
        ));
        assert!(drawn_as(
            style(y, "- removed"),
            own.removed_mark.patch(own.removed)
        ));
        assert!(drawn_as(style(y, "text"), own.text), "{choice:?}");
        assert!(drawn_as(style(y, "dimmed"), own.dimmed), "{choice:?}");
        assert!(drawn_as(cloud, own.cloud), "{choice:?}");
        assert!(drawn_as(style(y, theme_label(choice)), THEME.title));
    }
    assert!(drawn_as(style(5, "›"), THEME.bullet));
    assert!(drawn_as(style(2, "Theme"), THEME.title));
}

#[test]
fn the_theme_picker_describes_the_theme_under_the_cursor() {
    let mut app = picking_theme();
    press(&mut app, KeyCode::Up);
    let lines = text(drawn_rows(&app, THEME_LIVE_ROWS).backend().buffer());
    assert_eq!(
        lines[4],
        " › Light      12 + added  12 - removed  text  dimmed"
    );
    assert_eq!(lines[7], "Colors for a light terminal background.");
    press(&mut app, KeyCode::Up);
    let lines = text(drawn_rows(&app, THEME_LIVE_ROWS).backend().buffer());
    assert_eq!(lines[7], "Colors for a dark terminal background.");
}

#[test]
fn the_theme_picker_keeps_the_pointer_and_labels_on_a_narrow_terminal() {
    let app = picking_theme();
    let lines = text(drawn_at(&app, 40, THEME_LIVE_ROWS).backend().buffer());
    assert!(lines[3].starts_with("   Dark "), "{lines:#?}");
    assert!(lines[4].starts_with("   Light "), "{lines:#?}");
    assert!(lines[5].starts_with(" › Terminal "), "{lines:#?}");
    assert!(lines[6].starts_with('─'), "{lines:#?}");
}

#[test]
fn a_warning_is_marked_in_the_warning_color() {
    let mut terminal = inline_terminal(WIDTH, 2);
    let note = Note::Warning("careful".to_owned());
    print_notes(&mut terminal, &[note], THEME, LIVE_ROWS).unwrap();
    let buffer = terminal.backend().buffer();
    let lines = text(buffer);
    assert_eq!(lines[0], "  ! careful");
    assert_eq!(buffer[(2, 0)].style().fg, THEME.warning.fg);
}

/// An app on Settings of a Mac named `Work Mac` whose kumo program is `exe`.
fn in_settings_with(exe: Option<&str>) -> App {
    let info = SettingsInfo {
        repo: "/h/.kumo/repo".into(),
        config: "/h/.kumo/config.toml".into(),
        exe: exe.map(Into::into),
    };
    let mut app = App::new("Mac".to_owned(), theme::DEFAULT, info);
    app.start();
    let opened = Outcome::Opened {
        merge_undone: false,
    };
    app.update(done(opened, Some(status(None, None))));
    press(&mut app, KeyCode::Char('o'));
    assert!(matches!(app.screen(), Screen::Settings(_)));
    app
}

/// An app on Settings of a Mac named `Work Mac` whose kumo program could not be found.
fn in_settings() -> App {
    in_settings_with(None)
}

fn settings_lines(app: &App) -> Vec<String> {
    text(drawn_rows(app, SETTINGS_LIVE_ROWS).backend().buffer())
}

#[test]
fn settings_shows_the_name_the_theme_and_the_paths() {
    let mut app = in_settings();
    let lines = settings_lines(&app);
    assert_eq!(lines.len(), 15, "{lines:#?}");
    assert_eq!(lines[2], "› Machine name     Work Mac");
    assert_eq!(lines[3], "  Theme            Terminal");
    assert_eq!(lines[4], "");
    assert_eq!(lines[5], "  Data repository  /h/.kumo/repo");
    assert_eq!(lines[6], "  Config file      /h/.kumo/config.toml");
    assert_eq!(lines[7], "  kumo program     unknown");
    assert_eq!(
        lines[8],
        "  Remote URL       https://github.com/you/.kumo.git"
    );
    assert_eq!(
        lines[9],
        "  Change it: git -C ~/.kumo/repo remote set-url origin <url>"
    );
    assert!(lines[10].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[11], "Written into every commit this Mac makes.");
    assert_eq!(lines[12], "↑/↓ move · Enter edit · Esc back");
    assert!(lines[13].starts_with(&format!("kumo {VERSION} · Work Mac")));

    let terminal = drawn_rows(&app, SETTINGS_LIVE_ROWS);
    let buffer = terminal.backend().buffer();
    assert!(drawn_as(buffer[(2, 9)].style(), THEME.hint));
    assert!(drawn_as(buffer[(0, 2)].style(), THEME.bullet));
    assert!(drawn_as(
        buffer[(cell_x(&lines[2], "Work Mac"), 2)].style(),
        THEME.value
    ));
    assert!(drawn_as(
        buffer[(cell_x(&lines[3], "Terminal"), 3)].style(),
        THEME.value
    ));

    press(&mut app, KeyCode::Down);
    let lines = settings_lines(&app);
    assert_eq!(lines[2], "  Machine name     Work Mac");
    assert_eq!(lines[3], "› Theme            Terminal");
    assert_eq!(lines[11], "The colors kumo draws with on this Mac.");
}

#[test]
fn settings_shows_none_with_how_to_add_a_remote_and_unknown_without_the_status() {
    let mut app = on_menu(Some(RepoStatus {
        remote_url: None,
        ..status(None, None)
    }));
    press(&mut app, KeyCode::Char('o'));
    let lines = settings_lines(&app);
    assert_eq!(lines[8], "  Remote URL       none");
    assert_eq!(
        lines[9],
        "  Add it: git -C ~/.kumo/repo remote add origin <url>"
    );

    let mut app = on_menu(Some(status(None, None)));
    app.update(testing::done_status_unread(Outcome::Opened {
        merge_undone: false,
    }));
    press(&mut app, KeyCode::Char('o'));
    assert!(matches!(app.screen(), Screen::Settings(_)));
    let lines = settings_lines(&app);
    assert_eq!(lines[8], "  Remote URL       unknown");
    assert_eq!(
        lines[9],
        "  Change it: git -C ~/.kumo/repo remote set-url origin <url>"
    );
}

#[test]
fn the_remote_url_hint_fits_sixty_cells() {
    let app = in_settings();
    assert_eq!(
        text(drawn_at(&app, 60, SETTINGS_LIVE_ROWS).backend().buffer())[9],
        "  Change it: git -C ~/.kumo/repo remote set-url origin <url>"
    );
}

#[test]
fn settings_escapes_control_characters_in_the_paths() {
    let app = in_settings_with(Some("/opt/kumo\u{7}/kumo"));
    assert_eq!(
        settings_lines(&app)[7],
        "  kumo program     /opt/kumo\\u{7}/kumo"
    );
}

#[test]
fn settings_shows_the_save_in_place_of_the_keys() {
    let mut app = in_settings();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Up);
    press(&mut app, KeyCode::Enter);
    assert!(matches!(app.screen(), Screen::Settings(_)));
    assert_eq!(live_rows(app.screen()), SETTINGS_LIVE_ROWS);
    let lines = settings_lines(&app);
    assert_eq!(lines[3], "› Theme            Light");
    assert_eq!(lines[12], "Saving the theme…");
    let narrow = drawn_at(&app, 10, SETTINGS_LIVE_ROWS);
    assert_eq!(text(narrow.backend().buffer())[12], "Saving th…");
}

#[test]
fn the_rename_field_takes_the_machine_name_row() {
    let mut app = in_settings();
    press(&mut app, KeyCode::Enter);
    let lines = settings_lines(&app);
    assert_eq!(lines[2], "  Machine name   › Work Mac");
    assert_eq!(lines[3], "  Theme            Terminal");
    assert_eq!(lines[7], "  kumo program     unknown");
    assert_eq!(lines[11], "Written into every commit this Mac makes.");
    assert_eq!(lines[12], "Enter save · Esc cancel");
    let mut terminal = drawn_rows(&app, SETTINGS_LIVE_ROWS);
    terminal.backend_mut().assert_cursor_position((27, 2));
}

#[test]
fn the_theme_picker_of_settings_marks_the_theme_in_use_now() {
    let mut app = in_settings();
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    press(&mut app, KeyCode::Up);
    let lines = settings_lines(&app);
    assert_eq!(lines[2], "Theme");
    assert_eq!(
        lines[3],
        "   Dark       12 + added  12 - removed  text  dimmed"
    );
    assert_eq!(
        lines[4],
        " › Light      12 + added  12 - removed  text  dimmed"
    );
    assert_eq!(
        lines[5],
        "   Terminal   12 + added  12 - removed  text  dimmed     now"
    );
    assert!(lines[6].starts_with('─'), "{lines:#?}");
    assert_eq!(lines[7], "Colors for a light terminal background.");
    assert_eq!(lines[12], "↑/↓ move · Enter select · Esc back");
}

#[test]
fn settings_keeps_its_height_and_waits_on_no_word_of_the_setup_script() {
    let settings = in_settings();
    let mut renaming = in_settings();
    press(&mut renaming, KeyCode::Enter);
    let mut picking = in_settings();
    press(&mut picking, KeyCode::Down);
    press(&mut picking, KeyCode::Enter);
    for app in [&settings, &renaming, &picking] {
        assert_eq!(live_rows(app.screen()), SETTINGS_LIVE_ROWS);
        let lines = settings_lines(app);
        for word in ["choose", "Path", "changes"] {
            assert!(!shows(&lines, word), "{word}: {lines:#?}");
        }
    }
    assert_eq!(SETTINGS_LIVE_ROWS, 15);
}

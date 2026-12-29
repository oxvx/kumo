//! The Files list, the question before applying it and the question before changing the
//! encryption of a tracked file.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::data::entry::Encryption;
use crate::data::syntax::dotenv::OpenEnd;
use crate::ops::files::{FileState, Group};
use crate::tui::app::{EncryptionChoice, FileList, Item, ListLine, Panel, ValuePicker, window};
use crate::tui::theme::Theme;
use crate::tui::view::{Key, Page, symbol_cells, text_cells};
use crate::tui::wording::{APPLY_QUESTION, CONVERT_QUESTION, refusal_label, values_encrypted};

/// Cells before a path: the pointer and the mark.
const LEAD: usize = 7;

/// The path column takes at most one of this many equal parts of the cells after [`LEAD`]; so does
/// the name column of the value picker.
const PATH_COLUMN_PARTS: usize = 2;

/// The cells the label of each encryption of the menu takes, so the descriptions after it line up.
const MENU_LABEL_CELLS: usize = 19;

const PATH_FIELD_KEYS: &[Key] = &[("Enter", "add"), ("Esc", "cancel")];
const MENU_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "choose"), ("Esc", "back")];
const PICKER_KEYS: &[Key] = &[
    ("↑/↓", "move"),
    ("Space", "mark"),
    ("Enter", "done"),
    ("Esc", "back"),
];
const PICKER_NONE_CHECKED_KEYS: &[Key] = &[("↑/↓", "move"), ("Space", "mark"), ("Esc", "back")];
const ADD_PATH_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "type a path"), ("Esc", "back")];
const ADDING_KEYS: &[Key] = &[
    ("↑/↓", "move"),
    ("Space", "mark"),
    ("e", "encryption"),
    ("Enter", "apply"),
    ("Esc", "back"),
];
const MARKABLE_KEYS: &[Key] = &[
    ("↑/↓", "move"),
    ("Space", "mark"),
    ("Enter", "apply"),
    ("Esc", "back"),
];
const FIRST_MARK_KEYS: &[Key] = &[("↑/↓", "move"), ("Space", "mark"), ("Esc", "back")];
const CONVERTIBLE_KEYS: &[Key] = &[
    ("↑/↓", "move"),
    ("Space", "mark"),
    ("e", "encryption"),
    ("Esc", "back"),
];
const APPLY_KEYS: &[Key] = &[("↑/↓", "move"), ("Enter", "apply"), ("Esc", "back")];
const MOVE_KEYS: &[Key] = &[("↑/↓", "move"), ("Esc", "back")];

/// The lines of `list` around the cursor, `visible` rows of them, filled with empty rows, in
/// `width` cells. `running` replaces the keys while a job runs.
pub(super) fn page(
    list: &FileList,
    running: Option<&'static str>,
    visible: usize,
    width: usize,
    theme: &Theme,
) -> Page {
    let mut page = Page {
        keys: keys(list),
        progress: running,
        ..Page::default()
    };
    if let Some(panel) = list.panel() {
        let item = &list.items()[list.cursor()];
        let rows = match panel {
            Panel::Encryption(cursor) => encryption_menu(item, *cursor, theme),
            Panel::Values(picker) => value_picker(item, picker, visible, width, theme),
        };
        for row in rows.into_iter().take(visible) {
            page.row(row);
        }
        while page.rows.len() < visible {
            page.row(Line::default());
        }
        return page;
    }
    let lines = list.lines();
    let (first, cursor) = list.cursor_lines(&lines);
    let longest = list
        .items()
        .iter()
        .map(|item| text_cells(&item.row.path.to_string()))
        .max()
        .unwrap_or(0);
    let column = longest
        .min(width.saturating_sub(LEAD) / PATH_COLUMN_PARTS)
        .max(1);
    for (at, line) in lines
        .iter()
        .enumerate()
        .skip(window(list.top(), first, cursor, visible))
        .take(visible)
    {
        let pointer = if at == cursor { " › " } else { "   " };
        match line {
            ListLine::Group(group) => {
                page.row(Line::styled(format!("  {}", label(*group)), theme.title));
            }
            ListLine::Item(at) => page.row(item_line(&list.items()[*at], pointer, column, theme)),
            ListLine::Gap => page.row(Line::default()),
            ListLine::AddPath => match list.path_field() {
                Some(input) => page.text_field("Path", input, true, theme),
                None => page.row(Line::from(vec![
                    Span::styled(pointer, theme.bullet),
                    Span::styled("+ Add another path…", theme.key),
                ])),
            },
        }
    }
    while page.rows.len() < visible {
        page.row(Line::default());
    }
    page
}

/// The title of the encryption menu, then a row for each encryption with what it encrypts. The
/// values row is dimmed when values encryption cannot be chosen for `item`. For a tracked `item`,
/// `now` ends the row of its encryption.
fn encryption_menu(item: &Item, cursor: EncryptionChoice, theme: &Theme) -> Vec<Line<'static>> {
    let path = &item.row.path;
    let mut rows = vec![Line::styled(format!("Encryption of {path}"), theme.title)];
    let values = item.values_in_menu();
    let now = item
        .tracked_id()
        .map(|_| EncryptionChoice::of(&item.encryption));
    for choice in EncryptionChoice::ALL {
        let (label, description) = match choice {
            EncryptionChoice::File => ("Encrypted", "the whole file"),
            EncryptionChoice::Values if values => {
                ("Values encrypted", "only the values you choose")
            }
            EncryptionChoice::Values => ("Values encrypted", "only for files of NAME=value lines"),
            EncryptionChoice::None => (
                "Not encrypted",
                "anyone who can read the remote can read it",
            ),
        };
        let pointer = if choice == cursor { " › " } else { "   " };
        let dimmed = choice == EncryptionChoice::Values && !values;
        let (line_style, description_style) = if dimmed {
            (theme.dimmed, Style::new())
        } else {
            (Style::new(), theme.text)
        };
        let mut spans = vec![
            Span::styled(pointer, theme.bullet),
            Span::raw(format!("{label:<MENU_LABEL_CELLS$}")),
            Span::styled(description, description_style),
        ];
        if now == Some(choice) {
            spans.push(Span::styled("  now", theme.value));
        }
        rows.push(Line::from(spans).style(line_style));
    }
    rows
}

/// The title of `picker` of `item`, then its variables around the cursor, `visible` rows in all:
/// each with its mark and name, then `looks secret` for a suggested one or, dimmed, the
/// [`open_end_label`] of one that cannot be checked.
fn value_picker(
    item: &Item,
    picker: &ValuePicker,
    visible: usize,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let path = &item.row.path;
    let mut rows = vec![Line::styled(
        format!("Values to encrypt in {path}"),
        theme.title,
    )];
    let variables = picker.variables();
    let longest = variables
        .iter()
        .map(|variable| text_cells(&variable.name))
        .max()
        .unwrap_or(0);
    let column = longest
        .min(width.saturating_sub(LEAD) / PATH_COLUMN_PARTS)
        .max(1);
    let shown = visible.saturating_sub(1);
    let cursor = picker.cursor();
    for (at, variable) in variables
        .iter()
        .enumerate()
        .skip(window(picker.top(), cursor, cursor, shown))
        .take(shown)
    {
        let pointer = if at == cursor { " › " } else { "   " };
        let mark = if picker.checked()[at] { "[x] " } else { "[ ] " };
        let mut spans = vec![
            Span::styled(pointer, theme.bullet),
            Span::raw(mark),
            Span::raw(format!("{}  ", fit_end(&variable.name, column))),
        ];
        let line = if let Some(open_end) = variable.open_end {
            spans.push(Span::raw(open_end_label(open_end)));
            Line::from(spans).style(theme.dimmed)
        } else {
            if variable.suggested {
                spans.push(Span::styled("looks secret", theme.warning));
            }
            Line::from(spans)
        };
        rows.push(line);
    }
    rows
}

fn open_end_label(open_end: OpenEnd) -> &'static str {
    match open_end {
        OpenEnd::Quote => "unclosed quote",
        OpenEnd::Backslash => "ends with a backslash",
    }
}

/// The keys that do something with the cursor where it is.
fn keys(list: &FileList) -> &'static [Key] {
    if list.path_field().is_some() {
        return PATH_FIELD_KEYS;
    }
    match list.panel() {
        Some(Panel::Encryption(_)) => return MENU_KEYS,
        Some(Panel::Values(picker)) if picker.any_checked() => return PICKER_KEYS,
        Some(Panel::Values(_)) => return PICKER_NONE_CHECKED_KEYS,
        None => {}
    }
    let Some(item) = list.items().get(list.cursor()) else {
        return ADD_PATH_KEYS;
    };
    match (item.markable(), item.adding(), list.any_marked()) {
        (_, true, _) => ADDING_KEYS,
        (true, false, true) => MARKABLE_KEYS,
        (true, false, false) if item.convertible() => CONVERTIBLE_KEYS,
        (true, false, false) => FIRST_MARK_KEYS,
        (false, _, true) => APPLY_KEYS,
        (false, _, false) => MOVE_KEYS,
    }
}

/// Asks whether to apply the marked files.
pub(super) fn confirm_page(theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[("y/Enter", "apply"), ("n/Esc", "back")],
        ..Page::default()
    };
    page.row(Line::styled(format!("{APPLY_QUESTION} (y/n)"), theme.title));
    page
}

/// Asks whether to change the encryption of a tracked file.
pub(super) fn convert_page(theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[("y/Enter", "change"), ("n/Esc", "back")],
        ..Page::default()
    };
    page.row(Line::styled(
        format!("{CONVERT_QUESTION} (y/n)"),
        theme.title,
    ));
    page
}

fn label(group: Group) -> &'static str {
    match group {
        Group::Shell => "Shell",
        Group::Git => "Git",
        Group::Ssh => "SSH",
        Group::Editor => "Editor",
        Group::Terminal => "Terminal",
        Group::Tool => "Tools",
        Group::Other => "Other",
    }
}

/// `item` after `pointer`: its mark, its path in `column` cells, then what applying will do to it
/// when marked, or what it is now. A file that cannot be marked is dimmed.
fn item_line(item: &Item, pointer: &'static str, column: usize, theme: &Theme) -> Line<'static> {
    let mark = if item.marked { "[x] " } else { "[ ] " };
    let mut spans = vec![
        Span::styled(pointer, theme.bullet),
        Span::raw(mark),
        Span::raw(format!("{}  ", fit_end(&item.row.path.to_string(), column))),
    ];
    match (&item.row.state, item.marked) {
        (FileState::Tracked { .. }, true) => {
            spans.push(Span::styled("− stop tracking", theme.removed_mark));
        }
        (FileState::Addable(scan), true) => {
            spans.push(Span::styled("+ add", theme.added_mark));
            let secrets_left = match &item.encryption {
                Encryption::None => {
                    spans.push(Span::styled("  not encrypted", theme.pending));
                    !scan.warning.is_empty()
                }
                Encryption::Values(secrets) => {
                    let n = secrets.identifiers().len();
                    spans.push(Span::styled(
                        format!("  {}", values_encrypted(n)),
                        theme.text,
                    ));
                    item.private_key_unencrypted()
                        || !item.unencrypted_secrets().is_empty()
                        || !item.commented_secrets().is_empty()
                }
                Encryption::File => false,
            };
            if secrets_left {
                spans.push(Span::styled("  ! secrets", theme.warning));
            }
        }
        (FileState::Tracked { encryption, .. }, false) => {
            spans.push(Span::styled("tracked", theme.text));
            match encryption {
                Encryption::None => spans.push(Span::styled("  not encrypted", theme.text)),
                Encryption::Values(secrets) => spans.push(Span::styled(
                    format!("  {}", values_encrypted(secrets.identifiers().len())),
                    theme.text,
                )),
                Encryption::File => {}
            }
        }
        (FileState::Addable(_), false) => {}
        (FileState::Missing, _) => spans.push(Span::raw("not found")),
        (FileState::SameFileAs(other), _) => spans.push(Span::raw(format!("same file as {other}"))),
        (FileState::Refused(refusal), _) => spans.push(Span::raw(format!(
            "cannot be added: {}",
            refusal_label(refusal)
        ))),
    }
    let style = if item.markable() {
        Style::new()
    } else {
        theme.dimmed
    };
    Line::from(spans).style(style)
}

/// `text` filled with spaces to `width` cells, or `…` and as much of its end as fits, filled to
/// `width` cells. Empty when `width` is 0.
fn fit_end(text: &str, width: usize) -> String {
    let all = text_cells(text);
    if all <= width {
        return format!("{text}{}", " ".repeat(width - all));
    }
    if width == 0 {
        return String::new();
    }
    let mut used = 0;
    let mut tail = Vec::new();
    let span = Span::raw(text);
    let graphemes: Vec<_> = span.styled_graphemes(Style::default()).collect();
    for grapheme in graphemes.iter().rev() {
        let one = symbol_cells(grapheme.symbol);
        if used + one > width - 1 {
            break;
        }
        used += one;
        tail.push(grapheme.symbol);
    }
    let tail: String = tail.into_iter().rev().collect();
    format!("…{}{tail}", " ".repeat(width - 1 - used))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_filled_or_cut_at_its_start_by_cells() {
        assert_eq!(fit_end("~/.a", 6), "~/.a  ");
        assert_eq!(fit_end("~/.ssh/keys/github", 8), "…/github");
        assert_eq!(fit_end("~/日本語", 6), "… 本語");
        assert_eq!(fit_end("~/.a", 0), "");
        assert_eq!(fit_end("~/ab❤\u{fe0f}", 4), "…b❤\u{fe0f}");
    }
}

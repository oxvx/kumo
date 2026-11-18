//! The Files list and the question before applying it.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::data::entry::Encryption;
use crate::ops::files::{FileState, Group};
use crate::tui::app::{FileList, Item, ListLine, window};
use crate::tui::theme::Theme;
use crate::tui::view::{Key, Page};
use crate::tui::wording::{APPLY_QUESTION, refusal_label};

/// Cells before a path: the pointer and the mark.
const LEAD: usize = 7;

/// The path column takes at most one of this many equal parts of the cells after [`LEAD`].
const PATH_COLUMN_PARTS: usize = 2;

const PATH_FIELD_KEYS: &[Key] = &[("Enter", "add"), ("Esc", "cancel")];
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
    let lines = list.lines();
    let (first, cursor) = list.cursor_lines(&lines);
    let longest = list
        .items()
        .iter()
        .map(|item| Span::raw(item.row.path.as_str()).width())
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

/// The keys that do something with the cursor where it is.
fn keys(list: &FileList) -> &'static [Key] {
    if list.path_field().is_some() {
        return PATH_FIELD_KEYS;
    }
    let Some(item) = list.items().get(list.cursor()) else {
        return ADD_PATH_KEYS;
    };
    match (item.markable(), item.adding(), list.any_marked()) {
        (_, true, _) => ADDING_KEYS,
        (true, false, true) => MARKABLE_KEYS,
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
        Span::raw(format!("{}  ", fit_end(item.row.path.as_str(), column))),
    ];
    match (&item.row.state, item.marked) {
        (FileState::Tracked { .. }, true) => {
            spans.push(Span::styled("− stop tracking", theme.removed_mark));
        }
        (FileState::Addable { warning }, true) => {
            spans.push(Span::styled("+ add", theme.added_mark));
            if item.unencrypted {
                spans.push(Span::styled("  not encrypted", theme.pending));
                if !warning.is_empty() {
                    spans.push(Span::styled("  ! secrets", theme.warning));
                }
            }
        }
        (FileState::Tracked { encryption, .. }, false) => {
            spans.push(Span::styled("tracked", theme.text));
            if *encryption == Encryption::None {
                spans.push(Span::styled("  not encrypted", theme.text));
            }
        }
        (FileState::Addable { .. }, false) => {}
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
    let cells = |s: &str| Span::raw(s).width();
    let all = cells(text);
    if all <= width {
        return format!("{text}{}", " ".repeat(width - all));
    }
    if width == 0 {
        return String::new();
    }
    let mut used = 0;
    let mut tail = Vec::new();
    for c in text.chars().rev() {
        let one = cells(c.encode_utf8(&mut [0; 4]));
        if used + one > width - 1 {
            break;
        }
        used += one;
        tail.push(c);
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
    }
}

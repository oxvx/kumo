//! The lines that show how this machine's version of a conflicting file differs from the other
//! version.

use similar::{ChangeTag, TextDiff};

use crate::sync::{Choice, ConflictKind};
use crate::tui::app::report::printable;
use crate::tui::wording::{choice_label, count};

/// Unchanged lines shown around each change.
const CONTEXT_LINES: usize = 3;

/// Unchanged, removed and added lines shown for one file; the rest are counted.
const MAX_LINES: usize = 200;

/// Characters kept of one line.
const MAX_LINE_CHARS: usize = 400;

/// Larger versions are not compared.
const MAX_COMPARED_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DiffKind {
    Context,
    /// Only in this machine's version.
    Removed,
    /// Only in the other version.
    Added,
    /// Unchanged lines left out between two groups of changes.
    Gap,
    /// Anything else about the versions.
    Remark,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct DiffLine {
    pub(crate) kind: DiffKind,
    /// The line's number, counted from 1: in this machine's version for a removed line, in the
    /// other version for the others.
    pub(crate) number: Option<usize>,
    pub(crate) text: String,
}

fn remark(text: impl Into<String>) -> DiffLine {
    DiffLine {
        kind: DiffKind::Remark,
        number: None,
        text: text.into(),
    }
}

/// How one version can be shown.
enum Shown<'a> {
    /// The side removed the entry; its home file stays and is no longer synced.
    Forgotten,
    Text(&'a str),
    Binary(usize),
    TooLarge(usize),
}

impl<'a> Shown<'a> {
    /// A forgotten version for `None`; text when UTF-8 without NUL characters and at most
    /// [`MAX_COMPARED_BYTES`]; otherwise binary or too large.
    fn of(bytes: Option<&'a [u8]>) -> Self {
        let Some(bytes) = bytes else {
            return Self::Forgotten;
        };
        match std::str::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => {
                if bytes.len() <= MAX_COMPARED_BYTES {
                    Self::Text(text)
                } else {
                    Self::TooLarge(bytes.len())
                }
            }
            _ => Self::Binary(bytes.len()),
        }
    }

    /// The text to compare: empty for a forgotten version, `None` for one that is not compared.
    fn text(&self) -> Option<&'a str> {
        match self {
            Self::Forgotten => Some(""),
            Self::Text(text) => Some(text),
            Self::Binary(_) | Self::TooLarge(_) => None,
        }
    }

    fn describe(&self, side: &str) -> String {
        match self {
            Self::Forgotten => format!("{side}: no longer synced"),
            Self::Text(text) => format!("{side}: {}", bytes(text.len())),
            Self::Binary(len) => format!("{side}: binary, {}", bytes(*len)),
            Self::TooLarge(len) => format!("{side}: {}, too large to compare", bytes(*len)),
        }
    }

    fn label(&self, side: &str) -> String {
        match self {
            Self::Forgotten => format!("{side} (no longer synced)"),
            _ => side.to_owned(),
        }
    }
}

/// `1 byte`, `2 bytes`.
fn bytes(len: usize) -> String {
    count(len, "byte")
}

/// How `mine`, this machine's version, differs from `theirs`, the other version of a conflict of
/// `kind`; `None` is a version that removed the entry. The changed lines with [`CONTEXT_LINES`]
/// around them when both versions are text or forgotten, after a line naming the sides; otherwise
/// one line for each version. The sides are named by [`choice_label`].
pub(crate) fn lines(
    kind: ConflictKind,
    mine: Option<&[u8]>,
    theirs: Option<&[u8]>,
) -> Vec<DiffLine> {
    let (old, new) = (Shown::of(mine), Shown::of(theirs));
    let (ours, other) = (
        choice_label(kind, Choice::Mine),
        choice_label(kind, Choice::Theirs),
    );
    let (Some(old_text), Some(new_text)) = (old.text(), new.text()) else {
        return vec![remark(old.describe(ours)), remark(new.describe(other))];
    };
    let mut lines = vec![remark(format!(
        "- {} · + {}",
        old.label(ours),
        new.label(other)
    ))];
    let diff = TextDiff::from_lines(old_text, new_text);
    let groups = diff.grouped_ops(CONTEXT_LINES);
    if groups.is_empty() {
        let one_forgotten = matches!(old, Shown::Forgotten) != matches!(new, Shown::Forgotten);
        lines.push(remark(if one_forgotten {
            "The other version is an empty file."
        } else {
            "The two versions are the same."
        }));
        return lines;
    }
    let total: usize = groups
        .iter()
        .flatten()
        .map(|op| diff.iter_changes(op).count())
        .sum();
    let mut shown = 0;
    'groups: for (at, group) in groups.iter().enumerate() {
        if shown == MAX_LINES {
            break;
        }
        if at > 0 {
            lines.push(DiffLine {
                kind: DiffKind::Gap,
                number: None,
                text: String::new(),
            });
        }
        for op in group {
            for change in diff.iter_changes(op) {
                if shown == MAX_LINES {
                    break 'groups;
                }
                shown += 1;
                let (kind, index) = match change.tag() {
                    ChangeTag::Equal => (DiffKind::Context, change.new_index()),
                    ChangeTag::Delete => (DiffKind::Removed, change.old_index()),
                    ChangeTag::Insert => (DiffKind::Added, change.new_index()),
                };
                lines.push(DiffLine {
                    kind,
                    number: index.map(|index| index + 1),
                    text: shown_line(change.value()),
                });
                if change.missing_newline() {
                    lines.push(remark("\\ No newline at end of file"));
                }
            }
        }
    }
    if total > shown {
        lines.push(remark(format!("… {} more lines not shown", total - shown)));
    }
    lines
}

/// `text` without its line break, with tabs as four spaces and control characters as `?`, cut at
/// [`MAX_LINE_CHARS`].
fn shown_line(text: &str) -> String {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let text = text.strip_suffix('\r').unwrap_or(text);
    let text = printable(&text.replace('\t', "    "));
    if text.chars().count() <= MAX_LINE_CHARS {
        return text;
    }
    let mut cut: String = text.chars().take(MAX_LINE_CHARS).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One line `<prefix><n>` for each of `numbers`.
    fn numbered(prefix: &str, numbers: impl Iterator<Item = usize>) -> String {
        numbers
            .map(|n| prefix.to_owned() + &n.to_string() + "\n")
            .collect()
    }

    fn rows(lines: &[DiffLine]) -> Vec<(DiffKind, Option<usize>, &str)> {
        lines
            .iter()
            .map(|line| (line.kind, line.number, line.text.as_str()))
            .collect()
    }

    #[test]
    fn a_change_shows_numbered_lines_with_context() {
        use DiffKind::*;
        let mine = b"1\n2\n3\n4\nold\n6\n7\n8\n9\n";
        let theirs = b"1\n2\n3\n4\nnew\nmore\n6\n7\n8\n9\n";
        assert_eq!(
            rows(&lines(ConflictKind::Repository, Some(mine), Some(theirs))),
            [
                (Remark, None, "- this Mac · + the remote"),
                (Context, Some(2), "2"),
                (Context, Some(3), "3"),
                (Context, Some(4), "4"),
                (Removed, Some(5), "old"),
                (Added, Some(5), "new"),
                (Added, Some(6), "more"),
                (Context, Some(7), "6"),
                (Context, Some(8), "7"),
                (Context, Some(9), "8"),
            ]
        );
    }

    #[test]
    fn groups_far_apart_are_separated_by_a_gap() {
        let mine = numbered("", 1..=20);
        let theirs = mine.replace("2\n", "two\n").replace("19\n", "nineteen\n");
        let lines = lines(
            ConflictKind::Repository,
            Some(mine.as_bytes()),
            Some(theirs.as_bytes()),
        );
        let gaps = lines.iter().filter(|l| l.kind == DiffKind::Gap).count();
        assert_eq!(gaps, 1);
    }

    #[test]
    fn a_forgotten_version_shows_every_line_of_the_other() {
        let lines = lines(ConflictKind::Repository, None, Some(b"x\ny\n"));
        assert_eq!(
            lines[0].text,
            "- this Mac (no longer synced) · + the remote"
        );
        let added: Vec<_> = lines.iter().filter(|l| l.kind == DiffKind::Added).collect();
        assert_eq!(added.len(), 2);
        assert_eq!(
            super::lines(ConflictKind::Repository, None, Some(b""))[1].text,
            "The other version is an empty file."
        );
    }

    #[test]
    fn lines_are_made_printable_and_cut() {
        let mine = format!("\tx\r\n\u{1b}[31m\n{}\n", "y".repeat(500));
        let lines = lines(ConflictKind::Repository, Some(mine.as_bytes()), Some(b"z"));
        let removed: Vec<&str> = lines
            .iter()
            .filter(|l| l.kind == DiffKind::Removed)
            .map(|l| l.text.as_str())
            .collect();
        assert_eq!(removed[0], "    x");
        assert_eq!(removed[1], "?[31m");
        assert_eq!(removed[2].chars().count(), MAX_LINE_CHARS + 1);
        assert!(removed[2].ends_with('…'));
        assert!(
            lines
                .iter()
                .any(|l| l.kind == DiffKind::Remark && l.text == "\\ No newline at end of file")
        );
    }

    #[test]
    fn long_diffs_count_the_lines_not_shown() {
        let mine = numbered("", 0..300);
        let lines = lines(ConflictKind::Repository, Some(mine.as_bytes()), None);
        assert_eq!(
            lines.last().unwrap().text,
            format!("… {} more lines not shown", 300 - MAX_LINES)
        );
    }

    #[test]
    fn a_group_after_the_limit_is_left_out_whole() {
        let same = numbered("same", 0..10);
        let mine = numbered("a", 0..MAX_LINES) + &same + "b\n";
        let theirs = same + "c\n";
        let lines = lines(
            ConflictKind::Repository,
            Some(mine.as_bytes()),
            Some(theirs.as_bytes()),
        );
        assert_ne!(lines[lines.len() - 2].kind, DiffKind::Gap);
        assert!(lines.last().unwrap().text.ends_with("more lines not shown"));
    }

    #[test]
    fn versions_that_are_not_text_show_their_sizes() {
        use ConflictKind::*;
        assert_eq!(
            rows(&lines(Repository, Some(b"a\0b"), None)),
            [
                (DiffKind::Remark, None, "this Mac: binary, 3 bytes"),
                (DiffKind::Remark, None, "the remote: no longer synced"),
            ]
        );
        let large = vec![b'a'; MAX_COMPARED_BYTES + 1];
        assert_eq!(
            lines(Repository, Some(b"a"), Some(&large))[1].text,
            format!("the remote: {} bytes, too large to compare", large.len())
        );
        assert_eq!(
            lines(Repository, Some(&[0xff]), Some(b"a"))[0].text,
            "this Mac: binary, 1 byte"
        );
        assert_eq!(
            lines(Home, Some(&[0xff]), Some(&large))[1].text,
            format!(
                "the synced version: {} bytes, too large to compare",
                large.len()
            )
        );
    }

    #[test]
    fn a_home_conflict_names_the_synced_version() {
        let lines = lines(ConflictKind::Home, Some(b"a\n"), Some(b"b\n"));
        assert_eq!(lines[0].text, "- this Mac · + the synced version");
    }

    #[test]
    fn equal_versions_say_so() {
        let lines = lines(ConflictKind::Repository, Some(b"a\n"), Some(b"a\n"));
        assert_eq!(lines[1].text, "The two versions are the same.");
    }
}

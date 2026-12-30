//! The lines that show how this machine's version of a conflicting file differs from the other
//! version.

use similar::{ChangeTag, TextDiff};

use crate::error::printable;
use crate::sync::{Choice, ConflictKind, MAX_COMPARED_BYTES};
use crate::tui::wording::{choice_label, count};

/// Unchanged lines shown around each change.
const CONTEXT_LINES: usize = 3;

/// Unchanged, removed and added lines shown for one file; the rest are counted.
const MAX_LINES: usize = 200;

/// Lines shown of one run of consecutive removed or added lines; the rest of the run are counted
/// where it is cut.
const MAX_RUN_LINES: usize = 100;

/// Characters kept of one line.
const MAX_LINE_CHARS: usize = 400;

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
/// one line for each version. Each run of removed or added lines is cut at [`MAX_RUN_LINES`] with
/// a remark counting the rest of the run, unless [`MAX_LINES`] lines are shown before the cut.
/// Once [`MAX_LINES`] lines are shown, the lines not shown that no such remark counts are counted
/// in a last remark. The sides are named by [`choice_label`].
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
        lines.push(remark(match (&old, &new) {
            (Shown::Forgotten, Shown::Text(_)) => format!("{other}: empty file"),
            (Shown::Text(_), Shown::Forgotten) => format!("{ours}: empty file"),
            _ => "The two versions are the same.".to_owned(),
        }));
        return lines;
    }
    let total: usize = groups
        .iter()
        .flatten()
        .map(|op| diff.iter_changes(op).count())
        .sum();
    // `shown` counts the lines shown, `counted` the lines a remark at a cut run counts.
    let (mut shown, mut counted) = (0, 0);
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
            let changes: Vec<_> = diff.iter_changes(op).collect();
            for run in changes.chunk_by(|a, b| a.tag() == b.tag()) {
                let (kind, side) = match run[0].tag() {
                    ChangeTag::Equal => (DiffKind::Context, None),
                    ChangeTag::Delete => (DiffKind::Removed, Some(ours)),
                    ChangeTag::Insert => (DiffKind::Added, Some(other)),
                };
                let kept = if side.is_some() {
                    run.len().min(MAX_RUN_LINES)
                } else {
                    run.len()
                };
                for change in &run[..kept] {
                    if shown == MAX_LINES {
                        break 'groups;
                    }
                    shown += 1;
                    let index = match kind {
                        DiffKind::Removed => change.old_index(),
                        _ => change.new_index(),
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
                if kept < run.len()
                    && let Some(side) = side
                {
                    let left = run.len() - kept;
                    counted += left;
                    lines.push(remark(format!(
                        "… {} from {side} not shown",
                        count(left, "more line")
                    )));
                }
            }
        }
    }
    if total > shown + counted {
        lines.push(remark(format!(
            "… {} not shown",
            count(total - shown - counted, "more line")
        )));
    }
    lines
}

/// `text` without its line break, with tabs as four spaces and made [`printable`], cut at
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
    use proptest::prelude::*;
    use proptest::sample::Index;
    use proptest::test_runner::TestCaseError;
    use similar::DiffableStr;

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
            "the remote: empty file"
        );
        assert_eq!(
            super::lines(ConflictKind::Repository, Some(b""), None)[1].text,
            "this Mac: empty file"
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

    fn remarks(lines: &[DiffLine]) -> Vec<&str> {
        lines
            .iter()
            .filter(|line| line.kind == DiffKind::Remark)
            .map(|line| line.text.as_str())
            .collect()
    }

    fn count_of(lines: &[DiffLine], kind: DiffKind) -> usize {
        lines.iter().filter(|line| line.kind == kind).count()
    }

    #[test]
    fn long_diffs_count_the_lines_not_shown() {
        let mine = numbered("", 0..300);
        let lines = lines(ConflictKind::Repository, Some(mine.as_bytes()), None);
        assert_eq!(count_of(&lines, DiffKind::Removed), MAX_RUN_LINES);
        assert_eq!(
            remarks(&lines)[1..],
            ["… 200 more lines from this Mac not shown"]
        );
    }

    #[test]
    fn removed_lines_over_the_run_limit_leave_the_added_lines_shown() {
        let mine = numbered("a", 0..300);
        let lines = lines(
            ConflictKind::Repository,
            Some(mine.as_bytes()),
            Some(b"from the remote\n"),
        );
        let last = &lines[lines.len() - 2..];
        assert_eq!(
            rows(last),
            [
                (
                    DiffKind::Remark,
                    None,
                    "… 200 more lines from this Mac not shown"
                ),
                (DiffKind::Added, Some(1), "from the remote"),
            ]
        );
        assert_eq!(count_of(&lines, DiffKind::Removed), MAX_RUN_LINES);
        assert_eq!(lines[MAX_RUN_LINES].text, "a99");
    }

    #[test]
    fn each_side_over_the_run_limit_is_cut() {
        let mine = numbered("a", 0..300);
        let theirs = numbered("b", 0..150);
        let lines = lines(
            ConflictKind::Home,
            Some(mine.as_bytes()),
            Some(theirs.as_bytes()),
        );
        assert_eq!(count_of(&lines, DiffKind::Removed), MAX_RUN_LINES);
        assert_eq!(count_of(&lines, DiffKind::Added), MAX_RUN_LINES);
        assert_eq!(
            remarks(&lines)[1..],
            [
                "… 200 more lines from this Mac not shown",
                "… 50 more lines from the synced version not shown",
            ]
        );
    }

    #[test]
    fn a_run_at_the_run_limit_is_shown_whole() {
        let at_limit = numbered("a", 0..MAX_RUN_LINES);
        let lines = lines(ConflictKind::Repository, Some(at_limit.as_bytes()), None);
        assert_eq!(count_of(&lines, DiffKind::Removed), MAX_RUN_LINES);
        assert_eq!(remarks(&lines).len(), 1);
    }

    #[test]
    fn a_run_one_over_the_run_limit_is_cut_with_a_remark() {
        let over = numbered("a", 0..=MAX_RUN_LINES);
        let lines = lines(ConflictKind::Repository, None, Some(over.as_bytes()));
        assert_eq!(count_of(&lines, DiffKind::Added), MAX_RUN_LINES);
        assert_eq!(
            remarks(&lines)[1..],
            ["… 1 more line from the remote not shown"]
        );
    }

    /// Two removed runs of 150 lines and one removed line, each 10 unchanged lines apart: groups
    /// of 153, 156 and 4 lines.
    fn three_groups() -> Vec<DiffLine> {
        let (same, more) = (numbered("s", 0..10), numbered("t", 0..10));
        let mine = numbered("a", 0..150) + &same + &numbered("b", 0..150) + &more + "c\n";
        let theirs = same + &more;
        lines(
            ConflictKind::Repository,
            Some(mine.as_bytes()),
            Some(theirs.as_bytes()),
        )
    }

    #[test]
    fn a_group_after_the_limit_is_left_out_whole() {
        let lines = three_groups();
        assert_eq!(count_of(&lines, DiffKind::Gap), 1);
        assert_eq!(
            count_of(&lines, DiffKind::Removed) + count_of(&lines, DiffKind::Context),
            MAX_LINES
        );
        assert!(!lines.iter().any(|line| line.text == "c"));
    }

    #[test]
    fn the_last_remark_counts_the_lines_no_cut_counts() {
        // 100 + 3 + 3 + 94 lines are shown and 50 counted at the first cut; the last remark
        // counts the other 56 removed lines, the 3 unchanged lines after them and the 4 lines of
        // the last group.
        let lines = three_groups();
        assert_eq!(
            remarks(&lines)[1..],
            [
                "… 50 more lines from this Mac not shown",
                "… 63 more lines not shown",
            ]
        );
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

    /// A line without its line break: mostly from a small alphabet so that versions share lines,
    /// sometimes awkward characters, a line near [`MAX_LINE_CHARS`] or tabs that grow past it.
    fn line_text() -> impl Strategy<Value = String> {
        prop_oneof![
            8 => "[a-c]{0,3}",
            3 => "[a\t\r\u{1b}\u{7f}\u{85}가é\u{301}\u{202e}]{0,6}",
            1 => "[a가]{395,405}",
            1 => "\t{90,110}",
        ]
    }

    /// Up to 11 lines, each with `\n` or `\r\n` at its end.
    fn version_lines() -> impl Strategy<Value = Vec<String>> {
        prop::collection::vec((line_text(), prop_oneof![Just("\n"), Just("\r\n")]), 0..12)
            .prop_map(|lines| lines.into_iter().map(|(text, end)| text + end).collect())
    }

    /// Lines of two versions: unrelated, or the second made from the first by dropping lines,
    /// adding lines at the end or replacing one line with others.
    fn two_versions_lines() -> impl Strategy<Value = (Vec<String>, Vec<String>)> {
        prop_oneof![
            (version_lines(), version_lines()),
            version_lines().prop_flat_map(|old| {
                let len = old.len();
                (Just(old.clone()), prop::sample::subsequence(old, 0..=len))
            }),
            (version_lines(), version_lines()).prop_map(|(old, more)| {
                let new = old.iter().chain(&more).cloned().collect();
                (old, new)
            }),
            (version_lines(), any::<Index>(), version_lines()).prop_map(|(old, at, with)| {
                let mut new = old.clone();
                if !new.is_empty() {
                    let at = at.index(new.len());
                    new.splice(at..=at, with);
                }
                (old, new)
            }),
        ]
    }

    /// How a version's lines become its bytes: whether the version is there, whether the last
    /// line keeps its line break, and a NUL or invalid UTF-8 byte put in somewhere.
    #[derive(Clone, Debug)]
    struct Shape {
        present: bool,
        final_newline: bool,
        damage: Option<(Index, u8)>,
    }

    /// A [`Shape`]: the version there nine times in ten, damaged one time in ten.
    fn shape() -> impl Strategy<Value = Shape> {
        (
            prop::bool::weighted(0.9),
            any::<bool>(),
            prop::option::weighted(0.1, (any::<Index>(), prop_oneof![Just(0), Just(0xff)])),
        )
            .prop_map(|(present, final_newline, damage)| Shape {
                present,
                final_newline,
                damage,
            })
    }

    /// The bytes of a version with `lines` and `shape`.
    fn version(lines: &[String], shape: &Shape) -> Option<Vec<u8>> {
        if !shape.present {
            return None;
        }
        let mut text = lines.concat();
        if !shape.final_newline {
            let end = if text.ends_with("\r\n") { 2 } else { 1 };
            text.truncate(text.len().saturating_sub(end));
        }
        let mut bytes = text.into_bytes();
        if let Some((at, byte)) = &shape.damage {
            bytes.insert(at.index(bytes.len() + 1), *byte);
        }
        Some(bytes)
    }

    /// Either kind of conflict.
    fn conflict_kind() -> impl Strategy<Value = ConflictKind> {
        prop_oneof![Just(ConflictKind::Repository), Just(ConflictKind::Home)]
    }

    /// A conflict's kind and its two versions, `None` for a version that removed the entry. Either
    /// version may be the one made from the other.
    fn conflict() -> impl Strategy<Value = (ConflictKind, Option<Vec<u8>>, Option<Vec<u8>>)> {
        (
            conflict_kind(),
            two_versions_lines(),
            any::<bool>(),
            shape(),
            shape(),
        )
            .prop_map(|(kind, (old, new), swap, old_shape, new_shape)| {
                let (old, new) = if swap { (new, old) } else { (old, new) };
                (kind, version(&old, &old_shape), version(&new, &new_shape))
            })
    }

    /// Versions of up to 449 numbered lines, the second keeping and replacing runs of `step`
    /// lines in turn: short runs or runs over [`MAX_RUN_LINES`].
    fn long_versions() -> impl Strategy<Value = (Option<Vec<u8>>, Option<Vec<u8>>)> {
        (
            0..450usize,
            0..450usize,
            prop_oneof![1..5usize, 90..300usize],
        )
            .prop_map(|(old, new, step)| {
                let old = numbered("a", 0..old);
                let new: String = (0..new)
                    .step_by(step)
                    .map(|start| {
                        let prefix = if (start / step) % 2 == 0 { "a" } else { "b" };
                        numbered(prefix, start..(start + step).min(new))
                    })
                    .collect();
                (Some(old.into_bytes()), Some(new.into_bytes()))
            })
    }

    /// The number at the start of a `… N more line(s) … not shown` remark.
    fn not_shown(text: &str) -> Option<usize> {
        let rest = text.strip_prefix("… ")?;
        if !rest.ends_with(" not shown") {
            return None;
        }
        rest.split(' ').next()?.parse().ok()
    }

    /// Checks that `lines` is one remark for each version.
    fn check_not_compared(lines: &[DiffLine]) -> Result<(), TestCaseError> {
        prop_assert_eq!(lines.len(), 2, "{:?}", rows(lines));
        prop_assert!(lines.iter().all(|line| line.kind == DiffKind::Remark));
        Ok(())
    }

    /// Checks that `lines`, for versions `old` and `new` of a conflict of `kind` with the same
    /// text, is the remark naming the sides and a remark saying they are the same or, when one side
    /// removed the entry, that the other is an empty file.
    fn check_identical(
        lines: &[DiffLine],
        kind: ConflictKind,
        old: &Shown,
        new: &Shown,
    ) -> Result<(), TestCaseError> {
        let same = match (old, new) {
            (Shown::Forgotten, Shown::Text(_)) => {
                format!("{}: empty file", choice_label(kind, Choice::Theirs))
            }
            (Shown::Text(_), Shown::Forgotten) => {
                format!("{}: empty file", choice_label(kind, Choice::Mine))
            }
            _ => "The two versions are the same.".to_owned(),
        };
        prop_assert_eq!(lines[0].kind, DiffKind::Remark);
        prop_assert_eq!(
            rows(lines)[1..].to_vec(),
            [(DiffKind::Remark, None, same.as_str())]
        );
        Ok(())
    }

    /// Checks `line`, shown from a version split into `source`: nothing [`printable`] replaces,
    /// cut at [`MAX_LINE_CHARS`] with `…`, numbered after `last`, and the line of `source` under
    /// its number as [`shown_line`] shows it. Sets `last` to the line's number.
    fn check_shown_line(
        line: &DiffLine,
        source: &[&str],
        last: &mut usize,
    ) -> Result<(), TestCaseError> {
        prop_assert_eq!(&printable(&line.text), &line.text);
        let chars = line.text.chars().count();
        prop_assert!(
            chars <= MAX_LINE_CHARS || (chars == MAX_LINE_CHARS + 1 && line.text.ends_with('…')),
            "{line:?}"
        );
        let number = line.number.unwrap_or(0);
        prop_assert!(number > *last, "{line:?} after line {last}");
        *last = number;
        let original = source.get(number - 1);
        prop_assert!(original.is_some(), "{line:?}");
        prop_assert_eq!(&line.text, &shown_line(original.unwrap()));
        Ok(())
    }

    /// Checks that a gap is never the first or the last line and never next to another gap.
    fn check_gaps(lines: &[DiffLine]) -> Result<(), TestCaseError> {
        let gaps = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.kind == DiffKind::Gap);
        for (at, _) in gaps {
            prop_assert!(at > 0 && at + 1 < lines.len(), "{:?}", rows(lines));
            prop_assert_ne!(lines[at - 1].kind, DiffKind::Gap);
        }
        Ok(())
    }

    /// Checks that no run of removed lines and no run of added lines is longer than
    /// [`MAX_RUN_LINES`]. Remarks inside a run do not end it.
    fn check_runs(lines: &[DiffLine]) -> Result<(), TestCaseError> {
        let (mut removed_run, mut added_run) = (0, 0);
        for line in lines {
            match line.kind {
                DiffKind::Removed => (removed_run, added_run) = (removed_run + 1, 0),
                DiffKind::Added => (removed_run, added_run) = (0, added_run + 1),
                DiffKind::Context | DiffKind::Gap => (removed_run, added_run) = (0, 0),
                DiffKind::Remark => {}
            }
            prop_assert!(
                removed_run <= MAX_RUN_LINES && added_run <= MAX_RUN_LINES,
                "{:?}",
                rows(lines)
            );
        }
        Ok(())
    }

    /// Checks `lines` for two different texts against the texts and against the comparison
    /// `similar` makes of them.
    fn check_compared(
        lines: &[DiffLine],
        old_text: &str,
        new_text: &str,
    ) -> Result<(), TestCaseError> {
        let (old_lines, new_lines) = (old_text.tokenize_lines(), new_text.tokenize_lines());
        let (mut last_old, mut last_new) = (0, 0);
        for line in lines {
            match line.kind {
                DiffKind::Removed => check_shown_line(line, &old_lines, &mut last_old)?,
                DiffKind::Context | DiffKind::Added => {
                    check_shown_line(line, &new_lines, &mut last_new)?;
                }
                DiffKind::Gap | DiffKind::Remark => {}
            }
        }
        check_gaps(lines)?;
        check_runs(lines)?;

        let (removed, added) = (
            count_of(lines, DiffKind::Removed),
            count_of(lines, DiffKind::Added),
        );
        let shown = removed + added + count_of(lines, DiffKind::Context);
        prop_assert!(shown <= MAX_LINES, "{shown}");
        let counted: Vec<usize> = lines
            .iter()
            .filter(|line| line.kind == DiffKind::Remark)
            .filter_map(|line| not_shown(&line.text))
            .collect();
        let diff = TextDiff::from_lines(old_text, new_text);
        let changes: usize = diff
            .grouped_ops(CONTEXT_LINES)
            .iter()
            .flatten()
            .map(|op| diff.iter_changes(op).count())
            .sum();
        prop_assert_eq!(shown + counted.iter().sum::<usize>(), changes);
        if counted.is_empty() {
            prop_assert_eq!(removed + new_lines.len(), added + old_lines.len());
        }
        Ok(())
    }

    /// Checks the lines [`lines`] gives for `mine` and `theirs` against the versions.
    fn check_lines(
        kind: ConflictKind,
        mine: Option<&[u8]>,
        theirs: Option<&[u8]>,
    ) -> Result<(), TestCaseError> {
        let lines = lines(kind, mine, theirs);
        let (old, new) = (Shown::of(mine), Shown::of(theirs));
        match (old.text(), new.text()) {
            (Some(old_text), Some(new_text)) if old_text == new_text => {
                check_identical(&lines, kind, &old, &new)
            }
            (Some(old_text), Some(new_text)) => check_compared(&lines, old_text, new_text),
            _ => check_not_compared(&lines),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn diff_lines_show_the_versions_lines_within_the_limits(
            (kind, mine, theirs) in conflict(),
        ) {
            check_lines(kind, mine.as_deref(), theirs.as_deref())?;
        }

        #[test]
        fn versions_that_are_not_both_compared_get_one_line_each(
            kind in conflict_kind(),
            mine in prop::option::of(prop_oneof![
                Just(b"a\0b\n".to_vec()),
                Just(vec![0xff]),
                Just(vec![b'a'; MAX_COMPARED_BYTES + 1]),
                Just(b"a\n".to_vec()),
            ]),
            theirs in prop_oneof![
                Just(b"\0".to_vec()),
                Just(b"x\n\xfe".to_vec()),
                Just(b"a\n".repeat(MAX_COMPARED_BYTES / 2 + 1)),
            ],
            swap in any::<bool>(),
        ) {
            let (mine, theirs) = if swap {
                (Some(theirs), mine)
            } else {
                (mine, Some(theirs))
            };
            check_not_compared(&lines(kind, mine.as_deref(), theirs.as_deref()))?;
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn long_diffs_count_every_line_they_do_not_show(
            kind in conflict_kind(),
            (mine, theirs) in long_versions(),
        ) {
            check_lines(kind, mine.as_deref(), theirs.as_deref())?;
        }
    }
}

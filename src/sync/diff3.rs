//! The line-based three-way merge of a file's two versions with the version they share, used
//! before asking about a conflict.

use similar::{Algorithm, DiffOp, capture_diff_slices};

/// Larger versions are not compared or merged.
pub(crate) const MAX_COMPARED_BYTES: usize = 256 * 1024;

/// `ours` and `theirs` merged against `base`, or `None` when they cannot be merged without asking.
///
/// A line is the bytes up to and including a `\n`; the last line may have no `\n`. The lines of
/// `base` kept by both sides divide the three versions into regions. In each region the result is
/// `theirs` when `ours` is `base`, and `ours` when `theirs` is `base` or both are the same; any
/// other region is a conflict. So two changes merge only when at least one unchanged line lies
/// between them. Where a kept line repeats, it is matched once to its first copies and once to
/// its last; the versions merge only when both give the same result. A version that holds a NUL
/// byte or is larger than [`MAX_COMPARED_BYTES`] is not merged.
pub(crate) fn merge(base: &[u8], ours: &[u8], theirs: &[u8]) -> Option<Vec<u8>> {
    if [base, ours, theirs]
        .iter()
        .any(|text| text.len() > MAX_COMPARED_BYTES || text.contains(&0))
    {
        return None;
    }
    let (base, ours, theirs) = (lines(base), lines(ours), lines(theirs));
    let common_ours = common(&base, &ours);
    let common_theirs = common(&base, &theirs);
    let first = merged_at(
        &base,
        &ours,
        &theirs,
        &first_places(&base, &ours, &common_ours),
        &first_places(&base, &theirs, &common_theirs),
    )?;
    let last = merged_at(
        &base,
        &ours,
        &theirs,
        &last_places(&base, &ours, &common_ours),
        &last_places(&base, &theirs, &common_theirs),
    )?;
    (first == last).then_some(first)
}

/// The merge of the three versions' lines, with `in_ours` and `in_theirs` giving for each line of
/// `base` the line of that side it is kept as.
fn merged_at(
    base: &[&[u8]],
    ours: &[&[u8]],
    theirs: &[&[u8]],
    in_ours: &[Option<usize>],
    in_theirs: &[Option<usize>],
) -> Option<Vec<u8>> {
    let shared = (0..base.len())
        .filter_map(|line| Some((line, in_ours[line]?, in_theirs[line]?)))
        .chain([(base.len(), ours.len(), theirs.len())]);
    let mut merged = Vec::new();
    let (mut base_start, mut ours_start, mut theirs_start) = (0, 0, 0);
    for (line, ours_end, theirs_end) in shared {
        let region = resolve(
            &base[base_start..line],
            &ours[ours_start..ours_end],
            &theirs[theirs_start..theirs_end],
        )?;
        merged.extend(region.iter().copied().flatten());
        if let Some(shared) = base.get(line) {
            merged.extend_from_slice(shared);
        }
        (base_start, ours_start, theirs_start) = (line + 1, ours_end + 1, theirs_end + 1);
    }
    Some(merged)
}

/// The lines of `text`, each with its `\n`.
fn lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|&byte| byte == b'\n').collect()
}

/// The lines the diff of `base` and `other` keeps, in order.
fn common<'l>(base: &[&'l [u8]], other: &[&'l [u8]]) -> Vec<&'l [u8]> {
    capture_diff_slices(Algorithm::Myers, base, other)
        .into_iter()
        .filter_map(|op| match op {
            DiffOp::Equal { old_index, len, .. } => Some(&base[old_index..old_index + len]),
            _ => None,
        })
        .flatten()
        .copied()
        .collect()
}

/// For each line of `base`, the line of `other` it is kept as, if any: each of `common` matched to
/// the first place in `base` and in `other` after the previous one.
fn first_places(base: &[&[u8]], other: &[&[u8]], common: &[&[u8]]) -> Vec<Option<usize>> {
    let mut kept = vec![None; base.len()];
    let (mut in_base, mut in_other) = (0, 0);
    for line in common {
        while base[in_base] != *line {
            in_base += 1;
        }
        while other[in_other] != *line {
            in_other += 1;
        }
        kept[in_base] = Some(in_other);
        (in_base, in_other) = (in_base + 1, in_other + 1);
    }
    kept
}

/// As [`first_places`], each of `common` matched to the last place before the next one.
fn last_places(base: &[&[u8]], other: &[&[u8]], common: &[&[u8]]) -> Vec<Option<usize>> {
    let mut kept = vec![None; base.len()];
    let (mut in_base, mut in_other) = (base.len(), other.len());
    for line in common.iter().rev() {
        in_base -= 1;
        while base[in_base] != *line {
            in_base -= 1;
        }
        in_other -= 1;
        while other[in_other] != *line {
            in_other -= 1;
        }
        kept[in_base] = Some(in_other);
    }
    kept
}

/// The lines a region merges to, or `None` when both sides changed it differently.
fn resolve<'r, 'l>(
    base: &[&'l [u8]],
    ours: &'r [&'l [u8]],
    theirs: &'r [&'l [u8]],
) -> Option<&'r [&'l [u8]]> {
    if ours == base {
        Some(theirs)
    } else if theirs == base || ours == theirs {
        Some(ours)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn merged(base: &str, ours: &str, theirs: &str) -> Option<String> {
        merge(base.as_bytes(), ours.as_bytes(), theirs.as_bytes())
            .map(|bytes| String::from_utf8(bytes).expect("UTF-8 in, UTF-8 out"))
    }

    #[test]
    fn changes_apart_are_merged() {
        let base = "a\nb\nc\n";
        assert_eq!(
            merged(base, "A\nb\nc\n", "a\nb\nC\n").as_deref(),
            Some("A\nb\nC\n")
        );
        assert_eq!(
            merged(base, "b\nc\n", "a\nb\nc\nd\n").as_deref(),
            Some("b\nc\nd\n"),
            "a removed line and an added line"
        );
    }

    #[test]
    fn changes_with_no_unchanged_line_between_are_not_merged() {
        let base = "a\nb\nc\n";
        assert_eq!(merged(base, "A\nb\nc\n", "a\nB\nc\n"), None, "next lines");
        assert_eq!(
            merged(base, "a\nx\nb\nc\n", "a\ny\nb\nc\n"),
            None,
            "same place"
        );
        assert_eq!(
            merged(base, "a\nb\nc\nx\n", "a\nb\nc\ny\n"),
            None,
            "both append"
        );
        assert_eq!(merged(base, "a\nB\nc\n", "a\nb\nC\n"), None);
    }

    #[test]
    fn a_repeated_line_removed_on_both_sides_is_removed_once() {
        assert_eq!(
            merged("h\nk\nd\nd\nd\nz\n", "H\nk\nd\nd\nz\n", "h\nk\nd\nd\nz\n").as_deref(),
            Some("H\nk\nd\nd\nz\n")
        );
        assert_eq!(
            merged("d\nd\nd\n", "d\nu\nd\n", "d\nd\n").as_deref(),
            Some("d\nu\nd\n")
        );
    }

    #[test]
    fn a_repeated_line_that_merges_one_way_only_is_not_merged() {
        assert_eq!(merged("d\n", "Z\nd\n", "d\nd\n"), None);
    }

    #[test]
    fn the_same_change_on_both_sides_is_made_once() {
        let base = "a\nb\nc\n";
        assert_eq!(
            merged(base, "a\nB\nc\n", "a\nB\nc\n").as_deref(),
            Some("a\nB\nc\n")
        );
        assert_eq!(
            merged(base, "a\nx\nb\nc\n", "a\nx\nb\nc\n").as_deref(),
            Some("a\nx\nb\nc\n"),
            "the same line added at the same place"
        );
    }

    #[test]
    fn line_ends_are_part_of_the_line() {
        assert_eq!(
            merged("a\nb\nc", "A\nb\nc", "a\nb\nc\n"),
            Some("A\nb\nc\n".to_owned()),
            "a line end added to the last line"
        );
        assert_eq!(
            merged("a\nb\nc", "a\nb\nc\nd", "a\nb\nc\n"),
            None,
            "both change the last line"
        );
        assert_eq!(
            merged("a\r\nb\r\nc\r\n", "A\r\nb\r\nc\r\n", "a\r\nb\r\nC\r\n").as_deref(),
            Some("A\r\nb\r\nC\r\n")
        );
        assert_eq!(
            merged("a\r\nb\r\nc\r\n", "a\nb\nc\n", "a\r\nb\r\nC\r\n"),
            None,
            "one side changes every line end"
        );
    }

    #[test]
    fn an_empty_base_merges_only_one_side_or_the_same() {
        assert_eq!(merged("", "a\n", "").as_deref(), Some("a\n"));
        assert_eq!(merged("", "a\n", "a\n").as_deref(), Some("a\n"));
        assert_eq!(merged("", "a\n", "b\n"), None);
    }

    #[test]
    fn binary_or_large_versions_are_not_merged() {
        assert_eq!(merge(b"a\n", b"a\0\n", b"a\n"), None);
        let large = vec![b'a'; MAX_COMPARED_BYTES + 1];
        assert_eq!(merge(&large, &large, &large), None);
        let limit = vec![b'a'; MAX_COMPARED_BYTES];
        assert_eq!(merge(&limit, &limit, &limit), Some(limit.clone()));
    }

    /// A text of a few short lines from a small alphabet, so versions share lines, the last line
    /// with or without a line end.
    fn text() -> impl Strategy<Value = Vec<u8>> {
        (
            prop::collection::vec("[ab]?\n", 0..8),
            prop::option::of("[ab]{1,2}"),
        )
            .prop_map(|(lines, last)| {
                let mut text = lines.concat();
                text.push_str(last.as_deref().unwrap_or(""));
                text.into_bytes()
            })
    }

    /// `count` distinct lines starting with `prefix`.
    fn numbered(prefix: &str, count: usize) -> Vec<String> {
        (0..count).map(|n| format!("{prefix}{n}\n")).collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn a_side_left_as_base_takes_the_other_side(base in text(), other in text()) {
            prop_assert_eq!(merge(&base, &other, &base), Some(other.clone()));
            prop_assert_eq!(merge(&base, &base, &other), Some(other.clone()));
            prop_assert_eq!(merge(&base, &other, &other), Some(other));
        }

        /// One side makes the other side's changes and adds a line of its own anywhere: the merge
        /// is that side, or is not made.
        #[test]
        fn a_side_with_one_more_change_is_merged_to_itself_or_not_at_all(
            base in text(),
            theirs in text(),
            at in 0usize..10,
        ) {
            let mut lines = lines(&theirs);
            let at = at.min(lines.len());
            let ours = if at == lines.len() && !(theirs.is_empty() || theirs.ends_with(b"\n")) {
                [theirs.as_slice(), b"\nunique"].concat()
            } else {
                lines.insert(at, b"unique\n");
                lines.concat()
            };
            let merged = merge(&base, &ours, &theirs);
            prop_assert!(merged.is_none() || merged == Some(ours.clone()), "{merged:?}");
        }

        #[test]
        fn merging_does_not_depend_on_which_side_is_which(
            base in text(),
            ours in text(),
            theirs in text(),
        ) {
            prop_assert_eq!(merge(&base, &ours, &theirs), merge(&base, &theirs, &ours));
        }

        /// Two changes of distinct lines with at least one unchanged line between them.
        #[test]
        fn changes_apart_always_merge_and_both_are_kept(
            count in 1usize..10,
            first in (0usize..10, 0usize..3),
            gap in 1usize..3,
            second in 0usize..3,
            added in (0usize..3, 0usize..3),
        ) {
            let base = numbered("b", count);
            let first_start = first.0.min(count - 1);
            let first_end = (first_start + first.1).min(count - 1);
            let second_start = first_end + gap;
            prop_assume!(second_start <= count);
            let second_end = (second_start + second).min(count);
            let replace = |start: usize, end: usize, with: &[String]| {
                let mut lines = base.clone();
                lines.splice(start..end, with.iter().cloned());
                lines
            };
            let ours_lines = numbered("x", added.0);
            let theirs_lines = numbered("y", added.1);
            let ours = replace(first_start, first_end, &ours_lines).concat();
            let theirs = replace(second_start, second_end, &theirs_lines).concat();
            let mut both = base.clone();
            both.splice(second_start..second_end, theirs_lines);
            both.splice(first_start..first_end, ours_lines);
            prop_assert_eq!(
                merge(base.concat().as_bytes(), ours.as_bytes(), theirs.as_bytes()),
                Some(both.concat().into_bytes())
            );
        }

        #[test]
        fn a_line_changed_differently_does_not_merge(count in 1usize..10, line in 0usize..10) {
            let base = numbered("b", count);
            let line = line.min(count - 1);
            let with = |text: &str| {
                let mut lines = base.clone();
                lines[line] = text.to_owned();
                lines.concat()
            };
            prop_assert_eq!(
                merge(base.concat().as_bytes(), with("x\n").as_bytes(), with("y\n").as_bytes()),
                None
            );
        }
    }
}

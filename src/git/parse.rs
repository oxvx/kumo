//! Parsers for git's machine-readable output, and the cleanup applied to its error output.

use crate::git::{CommitId, Divergence, ObjectId, StatusEntry, TreeItem};

/// Lines of git's error output kept in an error.
const MAX_STDERR_LINES: usize = 10;

/// Bytes of git's error output kept in an error.
const MAX_STDERR_BYTES: usize = 2000;

/// One commit id followed by a newline.
pub(crate) fn commit_id_line(out: &[u8]) -> Option<CommitId> {
    let line = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    line.parse().ok()
}

/// Fields separated by NUL, as printed by `-z`. Paths that are not UTF-8 are decoded lossily.
pub(crate) fn nul_separated(out: &[u8]) -> Vec<String> {
    out.split(|&b| b == 0)
        .filter(|field| !field.is_empty())
        .map(|field| String::from_utf8_lossy(field).into_owned())
        .collect()
}

/// `status --porcelain=v1 -z --no-renames`: records of `XY <path>` ending in NUL.
pub(crate) fn status_z(out: &[u8]) -> Option<Vec<StatusEntry>> {
    if out.is_empty() {
        return Some(Vec::new());
    }
    out.strip_suffix(b"\0")?
        .split(|&b| b == 0)
        .map(|record| match record {
            [index, worktree, b' ', path @ ..] if !path.is_empty() => Some(StatusEntry {
                index: *index,
                worktree: *worktree,
                path: String::from_utf8_lossy(path).into_owned(),
            }),
            _ => None,
        })
        .collect()
}

/// `rev-list --left-right --count HEAD...<other>`: `<ahead>\t<behind>\n`.
pub(crate) fn left_right_counts(out: &[u8]) -> Option<Divergence> {
    let line = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    let (ahead, behind) = line.split_once('\t')?;
    Some(Divergence {
        ahead: ahead.parse().ok()?,
        behind: behind.parse().ok()?,
    })
}

/// `ls-tree -z --full-tree <commit> -- <dir>/`: records of `<mode> <type> <id>\t<path>` ending in
/// NUL, each path starting with `dir_prefix`.
pub(crate) fn tree_items(out: &[u8], dir_prefix: &str) -> Option<Vec<TreeItem>> {
    if out.is_empty() {
        return Some(Vec::new());
    }
    out.strip_suffix(b"\0")?
        .split(|&b| b == 0)
        .map(|record| {
            let record = std::str::from_utf8(record).ok()?;
            let (info, path) = record.split_once('\t')?;
            let mut fields = info.split(' ');
            let (_mode, kind, object) = (fields.next()?, fields.next()?, fields.next()?);
            if fields.next().is_some() {
                return None;
            }
            let name = path.strip_prefix(dir_prefix)?;
            if name.is_empty() || name.contains('/') {
                return None;
            }
            Some(TreeItem {
                name: name.to_owned(),
                is_blob: kind == "blob",
                object: object.parse().ok()?,
            })
        })
        .collect()
}

/// `cat-file --batch-check` for `ids`: one `<id> blob <size>` line for each. The sizes, or `None`
/// when a line names another id, another type or a missing object.
pub(crate) fn batch_check(out: &[u8], ids: &[ObjectId]) -> Option<Vec<u64>> {
    let text = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() != ids.len() {
        return None;
    }
    lines
        .iter()
        .zip(ids)
        .map(|(line, id)| blob_header(line, id))
        .collect()
}

/// `cat-file --batch` for `ids`: for each, a `<id> blob <size>` line, the contents and a newline.
pub(crate) fn batch(out: &[u8], ids: &[ObjectId]) -> Option<Vec<Vec<u8>>> {
    let mut rest = out;
    let mut blobs = Vec::with_capacity(ids.len());
    for id in ids {
        let end = rest.iter().position(|&b| b == b'\n')?;
        let size = blob_header(std::str::from_utf8(&rest[..end]).ok()?, id)?;
        let size = usize::try_from(size).ok()?;
        let (contents, after) = rest[end + 1..].split_at_checked(size)?;
        rest = after.strip_prefix(b"\n")?;
        blobs.push(contents.to_vec());
    }
    rest.is_empty().then_some(blobs)
}

/// The size in a `<id> blob <size>` line about `id`.
fn blob_header(line: &str, id: &ObjectId) -> Option<u64> {
    let mut fields = line.split(' ');
    let (found, kind, size) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some() || found != id.as_str() || kind != "blob" {
        return None;
    }
    if !size.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    size.parse().ok()
}

/// Whether `push --porcelain` output reports a ref that `origin` refused because it has commits
/// that are not being pushed. A refusal by a hook on `origin` is not one.
pub(crate) fn push_rejected(stdout: &[u8]) -> bool {
    String::from_utf8_lossy(stdout)
        .lines()
        .any(|line| line.starts_with('!') && line.contains("\t[rejected]"))
}

/// Makes git's error output safe to show: hides credentials in URLs, replaces control characters
/// other than newlines with `?`, and keeps only the last lines.
pub(crate) fn sanitize_stderr(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text: String = redact_urls(&text)
        .chars()
        .map(|c| if c.is_control() && c != '\n' { '?' } else { c })
        .collect();
    let lines: Vec<&str> = text.trim().lines().collect();
    let kept = lines[lines.len().saturating_sub(MAX_STDERR_LINES)..].join("\n");
    let mut start = kept.len().saturating_sub(MAX_STDERR_BYTES);
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    kept[start..].to_owned()
}

/// Replaces the user information in every `scheme://user:password@host` with `***`.
fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&authority[at..]);
            }
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn reads_one_commit_id_line() {
        assert_eq!(
            commit_id_line(format!("{ID}\n").as_bytes()),
            Some(ID.parse().unwrap())
        );
        for bad in [ID.to_owned(), format!("{ID}\n{ID}\n"), "abc\n".to_owned()] {
            assert_eq!(commit_id_line(bad.as_bytes()), None, "{bad:?}");
        }
    }

    #[test]
    fn splits_nul_separated_fields() {
        assert_eq!(nul_separated(b"a\0dir/b c\0"), ["a", "dir/b c"]);
        assert_eq!(nul_separated(b""), Vec::<String>::new());
    }

    #[test]
    fn reads_porcelain_status() {
        let entries = status_z(b" M a\0?? dir/with space\0D  d\0UU e\0?? new\nline\0").unwrap();
        let summary: Vec<(u8, u8, &str)> = entries
            .iter()
            .map(|e| (e.index, e.worktree, e.path.as_str()))
            .collect();
        assert_eq!(
            summary,
            [
                (b' ', b'M', "a"),
                (b'?', b'?', "dir/with space"),
                (b'D', b' ', "d"),
                (b'U', b'U', "e"),
                (b'?', b'?', "new\nline"),
            ]
        );
        assert_eq!(status_z(b"").unwrap(), []);
        assert_eq!(status_z(b" M a"), None);
        assert_eq!(status_z(b"M\0"), None);
        assert_eq!(status_z(b"\0"), None);
    }

    #[test]
    fn reads_left_right_counts() {
        assert_eq!(
            left_right_counts(b"2\t1\n"),
            Some(Divergence {
                ahead: 2,
                behind: 1
            })
        );
        for bad in [&b"2 1\n"[..], b"2\t1", b"x\t1\n"] {
            assert_eq!(left_right_counts(bad), None);
        }
    }

    fn object(c: char) -> ObjectId {
        c.to_string().repeat(40).parse().unwrap()
    }

    #[test]
    fn reads_tree_items() {
        let (a, b) = (object('a'), object('b'));
        let out = format!(
            "100644 blob {a}\tentries/x.toml\0040000 tree {b}\tentries/sub\0120000 blob {b}\tentries/l\0"
        );
        let items = tree_items(out.as_bytes(), "entries/").unwrap();
        let summary: Vec<(&str, bool, &ObjectId)> = items
            .iter()
            .map(|item| (item.name.as_str(), item.is_blob, &item.object))
            .collect();
        assert_eq!(
            summary,
            [("x.toml", true, &a), ("sub", false, &b), ("l", true, &b)]
        );
        assert_eq!(tree_items(b"", "entries/").unwrap(), []);
        for bad in [
            format!("100644 blob {a}\tentries/x"),
            format!("100644 blob {a}\tstore/x\0"),
            format!("100644 blob {a}\tentries/a/b\0"),
            format!("100644 blob {a}\tentries/\0"),
            "100644 blob abc\tentries/x\0".to_owned(),
            format!("100644 blob {a} x\tentries/x\0"),
        ] {
            assert_eq!(tree_items(bad.as_bytes(), "entries/"), None, "{bad:?}");
        }
    }

    #[test]
    fn reads_batch_output() {
        let (a, b) = (object('a'), object('b'));
        let ids = [a.clone(), b.clone()];
        let check = format!("{a} blob 3\n{b} blob 0\n");
        assert_eq!(batch_check(check.as_bytes(), &ids), Some(vec![3, 0]));
        for bad in [
            format!("{a} blob 3\n"),
            format!("{b} blob 3\n{a} blob 0\n"),
            format!("{a} tree 3\n{b} blob 0\n"),
            format!("{a} missing\n{b} blob 0\n"),
            format!("{a} blob +3\n{b} blob 0\n"),
            format!("{a} blob 3\n{b} blob 0"),
        ] {
            assert_eq!(batch_check(bad.as_bytes(), &ids), None, "{bad:?}");
        }

        let out = format!("{a} blob 3\nx\ny\n{b} blob 0\n\n");
        assert_eq!(
            batch(out.as_bytes(), &ids),
            Some(vec![b"x\ny".to_vec(), Vec::new()])
        );
        for bad in [
            format!("{a} blob 3\nx\ny\n"),
            format!("{a} blob 3\nx\nyz{b} blob 0\n\n"),
            format!("{a} blob 3\nx\ny\n{b} blob 0\n\nextra"),
            format!("{a} blob 9\nx\ny\n{b} blob 0\n\n"),
        ] {
            assert_eq!(batch(bad.as_bytes(), &ids), None, "{bad:?}");
        }
    }

    #[test]
    fn tells_a_rejected_push_from_other_failures() {
        let rejected =
            b"To /r.git\n!\trefs/heads/main:refs/heads/main\t[rejected] (fetch first)\nDone\n";
        assert!(push_rejected(rejected));
        for other in [
            &b"To /r.git\n!\trefs/heads/main:refs/heads/main\t[remote rejected] (pre-receive hook declined)\nDone\n"[..],
            b"To /r.git\n=\trefs/heads/main:refs/heads/main\t[up to date]\nDone\n",
            b"",
        ] {
            assert!(!push_rejected(other));
        }
    }

    #[test]
    fn hides_credentials_in_urls() {
        assert_eq!(
            sanitize_stderr(b"fatal: unable to access 'https://u:tok@host/x.git/': refused"),
            "fatal: unable to access 'https://***@host/x.git/': refused"
        );
        assert_eq!(
            sanitize_stderr(b"see https://tok@host:8443"),
            "see https://***@host:8443"
        );
        assert_eq!(sanitize_stderr(b"ssh://u:p@h:22/x"), "ssh://***@h:22/x");
        for kept in ["git@host:x.git not found", "https://host/x.git not found"] {
            assert_eq!(sanitize_stderr(kept.as_bytes()), kept);
        }
    }

    #[test]
    fn replaces_control_characters_and_keeps_the_tail() {
        assert_eq!(sanitize_stderr(b"\x1b[31mred\r\n"), "?[31mred?");
        let many = (0..20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let kept = sanitize_stderr(many.as_bytes());
        assert_eq!(kept.lines().count(), MAX_STDERR_LINES);
        assert!(kept.starts_with("line 10") && kept.ends_with("line 19"));
        let long = "가".repeat(1000);
        let kept = sanitize_stderr(long.as_bytes());
        assert!(kept.len() <= MAX_STDERR_BYTES && kept.chars().all(|c| c == '가'));
    }
}

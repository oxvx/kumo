//! Parsers for git's machine-readable output, and the cleanup applied to its error output.

use crate::git::{CommitId, Divergence, ItemKind, ObjectId, TreeItem};

/// Lines of git's error output kept in an error.
const MAX_STDERR_LINES: usize = 10;

/// Bytes of git's error output kept in an error.
const MAX_STDERR_BYTES: usize = 2000;

/// One commit id followed by a newline.
pub(crate) fn commit_id_line(out: &[u8]) -> Option<CommitId> {
    let line = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    line.parse().ok()
}

/// One object id followed by a newline.
pub(crate) fn object_id_line(out: &[u8]) -> Option<ObjectId> {
    let line = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    line.parse().ok()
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
/// NUL, each path starting with `dir_prefix` and each type `blob`, `tree` or `commit`.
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
            let kind = match kind {
                "blob" => ItemKind::Blob,
                "tree" => ItemKind::Tree,
                "commit" => ItemKind::Submodule,
                _ => return None,
            };
            let name = path.strip_prefix(dir_prefix)?;
            if name.is_empty() || name.contains('/') {
                return None;
            }
            Some(TreeItem {
                name: name.to_owned(),
                kind,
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

/// The reason `origin` gave in `push --porcelain` output for refusing a ref it received, such as
/// `pre-receive hook declined`: the text in parentheses after `[remote rejected]` of the first
/// such ref, made safe to show as [`sanitize_stderr`] does, and empty when there is none. `None`
/// when no ref was refused that way.
pub(crate) fn push_refusal(stdout: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stdout).lines().find_map(|line| {
        let (_refs, summary) = line.strip_prefix("!\t")?.split_once('\t')?;
        let reason = summary.strip_prefix("[remote rejected]")?.trim();
        let reason = reason
            .strip_prefix('(')
            .and_then(|inner| inner.strip_suffix(')'))
            .unwrap_or(reason);
        Some(sanitize_stderr(reason.as_bytes()))
    })
}

/// `push` error output split into lines at each `\n` and `\r`, without the
/// `error: failed to push some refs to '<url>'` line, empty lines, `remote:` lines with nothing
/// after them and the spaces git pads the end of each `remote:` line with, made safe to show as
/// [`sanitize_stderr`] does.
pub(crate) fn push_stderr(stderr: &[u8]) -> String {
    let kept: Vec<&[u8]> = stderr
        .split(|&b| b == b'\n' || b == b'\r')
        .map(<[u8]>::trim_ascii_end)
        .filter(|line| {
            !line.is_empty()
                && *line != b"remote:"
                && !line.starts_with(b"error: failed to push some refs to ")
        })
        .collect();
    sanitize_stderr(&kept.join(&b'\n'))
}

/// Makes git's error output safe to show: replaces control characters other than newlines with
/// `?`, hides credentials in URLs, and keeps only the last lines, without spaces at either end.
pub(crate) fn sanitize_stderr(stderr: &[u8]) -> String {
    let text: String = String::from_utf8_lossy(stderr)
        .chars()
        .map(|c| if c.is_control() && c != '\n' { '?' } else { c })
        .collect();
    let text = redact_urls(&text);
    let lines: Vec<&str> = text.trim().lines().collect();
    let kept = lines[lines.len().saturating_sub(MAX_STDERR_LINES)..].join("\n");
    let mut start = kept.len().saturating_sub(MAX_STDERR_BYTES);
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    kept[start..].trim_start().to_owned()
}

/// Replaces the user information in every `scheme://user:password@host` with `***`.
pub(crate) fn redact_urls(text: &str) -> String {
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
    fn reads_one_object_id_line() {
        assert_eq!(
            object_id_line(format!("{ID}\n").as_bytes()),
            Some(ID.parse().unwrap())
        );
        for bad in [ID.to_owned(), format!("{ID}\n{ID}\n"), "abc\n".to_owned()] {
            assert_eq!(object_id_line(bad.as_bytes()), None, "{bad:?}");
        }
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
            "100644 blob {a}\tentries/x.toml\0040000 tree {b}\tentries/sub\0120000 blob {b}\tentries/l\0160000 commit {a}\tentries/m\0"
        );
        let items = tree_items(out.as_bytes(), "entries/").unwrap();
        let summary: Vec<(&str, ItemKind, &ObjectId)> = items
            .iter()
            .map(|item| (item.name.as_str(), item.kind, &item.object))
            .collect();
        assert_eq!(
            summary,
            [
                ("x.toml", ItemKind::Blob, &a),
                ("sub", ItemKind::Tree, &b),
                ("l", ItemKind::Blob, &b),
                ("m", ItemKind::Submodule, &a),
            ]
        );
        assert_eq!(tree_items(b"", "entries/").unwrap(), []);
        for bad in [
            format!("100644 blob {a}\tentries/x"),
            format!("100644 blob {a}\tstore/x\0"),
            format!("100644 blob {a}\tentries/a/b\0"),
            format!("100644 blob {a}\tentries/\0"),
            "100644 blob abc\tentries/x\0".to_owned(),
            format!("100644 blob {a} x\tentries/x\0"),
            format!("100644 tag {a}\tentries/x\0"),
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
    fn reads_why_the_remote_refused_a_push() {
        let refused = |summary: &str| {
            let out = format!("To /r.git\n!\tHEAD:refs/heads/main\t{summary}\nDone\n");
            push_refusal(out.as_bytes())
        };
        for (summary, reason) in [
            (
                "[remote rejected] (pre-receive hook declined)",
                "pre-receive hook declined",
            ),
            ("[remote rejected]", ""),
            ("[remote rejected] (a (b) \"c\")", "a (b) \"c\""),
            ("[remote rejected] (a\tb\u{1b}[31m)", "a?b?[31m"),
            (
                "[remote rejected] (see https://u:tok@host/x)",
                "see https://***@host/x",
            ),
        ] {
            assert_eq!(refused(summary).as_deref(), Some(reason), "{summary}");
        }
        let two = b"!\tHEAD:refs/heads/a\t[rejected] (fetch first)\n\
                    !\tHEAD:refs/heads/b\t[remote rejected] (first)\n\
                    !\tHEAD:refs/heads/c\t[remote rejected] (second)\n";
        assert_eq!(push_refusal(two).as_deref(), Some("first"));
        for other in [
            &b"!\tHEAD:refs/heads/main\t[rejected] (fetch first)\n"[..],
            b"!\tHEAD:refs/heads/main\t[remote failure] (remote failed to report status)\n",
            b"=\tHEAD:refs/heads/main\t[up to date]\nDone\n",
            b"remote rejected\n",
            b"",
        ] {
            assert_eq!(push_refusal(other), None);
        }
    }

    #[test]
    fn push_error_output_keeps_only_the_remote_lines_made_safe() {
        let stderr = b"remote: closed        \nremote:         \nremote: \x1b[31mred\n\
                       remote: see https://u:tok@host/x        \n\
                       error: failed to push some refs to 'https://u:tok@host/x.git'\n";
        assert_eq!(
            push_stderr(stderr),
            "remote: closed\nremote: ?[31mred\nremote: see https://***@host/x"
        );
        assert_eq!(
            push_stderr(b"remote: x        \rremote: y        \r\n"),
            "remote: x\nremote: y"
        );
        assert_eq!(
            push_stderr(b"error: failed to push some refs to '/r.git'\n"),
            ""
        );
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
        assert_eq!(sanitize_stderr(b"https://u\tp@h/x"), "https://***@h/x");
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
        let cut_before_a_space = format!("a {}", "b".repeat(MAX_STDERR_BYTES - 1));
        assert_eq!(
            sanitize_stderr(cut_before_a_space.as_bytes()),
            "b".repeat(MAX_STDERR_BYTES - 1)
        );
    }
}

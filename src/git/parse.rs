//! Parsers for git's machine-readable output, and the cleanup applied to its error output.

use crate::git::{CommitId, Divergence, StatusEntry};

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

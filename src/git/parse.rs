//! Parsers for git's machine-readable output, and the cleanup applied to its error output.

use crate::error::printable;
use crate::git::{CommitId, Divergence, ItemKind, ItemMode, ObjectId, TreeItem};

/// Lines of git's error output kept in an error.
const MAX_STDERR_LINES: usize = 10;

/// Bytes of git's error output kept in an error.
const MAX_STDERR_BYTES: usize = 2000;

/// One commit id followed by a newline.
pub(crate) fn commit_id_line(out: &[u8]) -> Option<CommitId> {
    let line = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    line.parse().ok()
}

/// `cat-file --batch-check` for `revs`: for each, `<id> <type> <size>`, `<id> submodule` for a
/// submodule whose commit the repository lacks, or `<rev> missing` when it names nothing. The
/// size of each tree, `None` for anything else.
pub(crate) fn tree_sizes(out: &[u8], revs: &[String]) -> Option<Vec<Option<u64>>> {
    let text = std::str::from_utf8(out.strip_suffix(b"\n")?).ok()?;
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.len() != revs.len() {
        return None;
    }
    lines
        .iter()
        .zip(revs)
        .map(|(line, rev)| {
            if line.strip_suffix(" missing") == Some(rev.as_str()) {
                return Some(None);
            }
            if let Some(id) = line.strip_suffix(" submodule") {
                return id.parse::<ObjectId>().ok().map(|_| None);
            }
            let mut fields = line.split(' ');
            let (id, kind, size) = (fields.next()?, fields.next()?, fields.next()?);
            if fields.next().is_some() || id.parse::<ObjectId>().is_err() {
                return None;
            }
            if !size.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let size: u64 = size.parse().ok()?;
            Some((kind == "tree").then_some(size))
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

/// The mode and type fields `ls-tree` writes for each [`ItemMode`].
const TREE_MODES: [(&str, &str, ItemMode); 5] = [
    ("100644", "blob", ItemMode::Regular),
    ("100755", "blob", ItemMode::Executable),
    ("120000", "blob", ItemMode::Symlink),
    ("040000", "tree", ItemMode::Tree),
    ("160000", "commit", ItemMode::Submodule),
];

/// `ls-tree -l -z --full-tree <commit> [-- <path>]`: records of `<mode> <type> <id> <size>\t<path>`
/// ending in NUL, where the size is right-aligned with spaces and is `-` for a tree or a commit.
/// Each path starts with `dir_prefix`, has no `/` after it, and has a mode and type pair from
/// [`TREE_MODES`].
pub(crate) fn tree_items(out: &[u8], dir_prefix: &str) -> Option<Vec<TreeItem>> {
    if out.is_empty() {
        return Some(Vec::new());
    }
    out.strip_suffix(b"\0")?
        .split(|&b| b == 0)
        .map(|record| tree_item(record, dir_prefix))
        .collect()
}

/// One record of [`tree_items`], without its NUL.
fn tree_item(record: &[u8], dir_prefix: &str) -> Option<TreeItem> {
    let record = std::str::from_utf8(record).ok()?;
    let (info, path) = record.split_once('\t')?;
    let mut fields = info.split_ascii_whitespace();
    let (mode, kind, object, size) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    if fields.next().is_some() {
        return None;
    }
    let &(_, _, mode) = TREE_MODES
        .iter()
        .find(|&&(m, k, _)| (m, k) == (mode, kind))?;
    let size = match (mode.kind(), size) {
        (ItemKind::Blob, size) if size.bytes().all(|b| b.is_ascii_digit()) => {
            Some(size.parse().ok()?)
        }
        (ItemKind::Tree | ItemKind::Submodule, "-") => None,
        _ => return None,
    };
    let name = path.strip_prefix(dir_prefix)?;
    if name.is_empty() || name.contains('/') {
        return None;
    }
    Some(TreeItem {
        name: name.to_owned(),
        mode,
        object: object.parse().ok()?,
        size,
    })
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

/// Whether `stderr` is macOS's message that the Command Line Tools, which `/usr/bin/git` needs, are
/// not installed: a line starting with `xcrun: error:`, or with `xcode-select:` and holding
/// `No developer tools`.
pub(crate) fn developer_tools_missing(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).lines().any(|line| {
        line.starts_with("xcrun: error:")
            || (line.starts_with("xcode-select:") && line.contains("No developer tools"))
    })
}

/// What starts the output [`sanitize_stderr`] cut.
const CUT_MARK: &str = "…";

/// Makes git's error output safe to show: replaces what [`printable`] replaces, hides credentials
/// in URLs, removes spaces at either end, and keeps at most the last [`MAX_STDERR_LINES`] lines
/// and [`MAX_STDERR_BYTES`] bytes. Output cut to either limit starts with [`CUT_MARK`].
pub(crate) fn sanitize_stderr(stderr: &[u8]) -> String {
    let text = redact_urls(&printable(&String::from_utf8_lossy(stderr)));
    let lines: Vec<&str> = text.trim().lines().collect();
    let first = lines.len().saturating_sub(MAX_STDERR_LINES);
    let kept = lines[first..].join("\n");
    if first == 0 && kept.len() <= MAX_STDERR_BYTES {
        return kept;
    }
    let mut start = kept.len().saturating_sub(MAX_STDERR_BYTES - CUT_MARK.len());
    while !kept.is_char_boundary(start) {
        start += 1;
    }
    format!("{CUT_MARK}{}", kept[start..].trim_start())
}

/// Replaces the user information in every `scheme://user:password@host` with `***`: everything
/// after `://` up to the last `@` before the next quote, whitespace or `://`, so a password with
/// `/` in it is hidden too. An `@` in a path hides the host and the part of the path before it.
fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(tail.len())
            .min(tail.find("://").unwrap_or(tail.len()));
        let url = &tail[..end];
        match url.rfind('@') {
            Some(at) => {
                out.push_str("***");
                out.push_str(&url[at..]);
            }
            None => out.push_str(url),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// The scheme of `url` and what follows its user name or token, from the last `@` on; `None`
/// without `://` or without an `@` after it.
fn split_around_user_info(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    Some((scheme, &rest[rest.rfind('@')?..]))
}

/// Whether `url` is an `http` or `https` URL with an `@` after `://`, as a user name or token
/// before the host gives it.
pub(crate) fn http_url_has_user_info(url: &str) -> bool {
    split_around_user_info(url).is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// `url`, one remote URL, with everything between its first `://` and its last `@` replaced by
/// `***`.
pub(crate) fn redact_remote_url(url: &str) -> String {
    match split_around_user_info(url) {
        Some((scheme, from_at)) => format!("{scheme}://***{from_at}"),
        None => url.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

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
    fn reads_tree_sizes_and_missing_objects() {
        let revs = ["c:entries".to_owned(), "c:store".to_owned()];
        assert_eq!(
            tree_sizes(format!("{ID} tree 45\nc:store missing\n").as_bytes(), &revs),
            Some(vec![Some(45), None])
        );
        assert_eq!(
            tree_sizes(format!("{ID} blob 45\n{ID} tree 7\n").as_bytes(), &revs),
            Some(vec![None, Some(7)])
        );
        assert_eq!(
            tree_sizes(format!("{ID} submodule\n{ID} commit 9\n").as_bytes(), &revs),
            Some(vec![None, None])
        );
        assert_eq!(
            tree_sizes(format!("abc submodule\n{ID} tree 7\n").as_bytes(), &revs),
            None
        );
        for bad in [
            format!("{ID} tree 45\n"),
            format!("{ID} tree 45\nc:entries missing\n"),
            format!("{ID} tree -1\n{ID} tree 1\n"),
            format!("{ID} tree 4 5\n{ID} tree 1\n"),
            format!("abc tree 4\n{ID} tree 1\n"),
            format!("{ID} tree 45\n{ID} tree 1"),
        ] {
            assert_eq!(tree_sizes(bad.as_bytes(), &revs), None, "{bad:?}");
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
            "100644 blob {a}      12\tentries/x.toml\0\
             100755 blob {b} 12345678\tentries/run me\0\
             040000 tree {b}       -\tentries/sub\0\
             120000 blob {b}       7\tentries/l\0\
             160000 commit {a}       -\tentries/m\0\
             100644 blob {a}       0\tentries/e\0"
        );
        let item = |name: &str, mode, object: &ObjectId, size| TreeItem {
            name: name.to_owned(),
            mode,
            object: object.clone(),
            size,
        };
        assert_eq!(
            tree_items(out.as_bytes(), "entries/").unwrap(),
            [
                item("x.toml", ItemMode::Regular, &a, Some(12)),
                item("run me", ItemMode::Executable, &b, Some(12_345_678)),
                item("sub", ItemMode::Tree, &b, None),
                item("l", ItemMode::Symlink, &b, Some(7)),
                item("m", ItemMode::Submodule, &a, None),
                item("e", ItemMode::Regular, &a, Some(0)),
            ]
        );
        let top = format!("100644 blob {a}       9\tkumo.toml\0");
        assert_eq!(tree_items(top.as_bytes(), "").unwrap()[0].name, "kumo.toml");
        assert_eq!(tree_items(b"", "entries/").unwrap(), []);
        for bad in [
            format!("100644 blob {a}       1\tentries/x"),
            format!("100644 blob {a}       1 entries/x\0"),
            format!("100644 blob {a}       1\tstore/x\0"),
            format!("100644 blob {a}       1\tentries/a/b\0"),
            format!("100644 blob {a}       1\tentries/\0"),
            "100644 blob abc       1\tentries/x\0".to_owned(),
            format!("100644 blob {a}\tentries/x\0"),
            format!("100644 blob {a}       1 x\tentries/x\0"),
            format!("100644 tag {a}       1\tentries/x\0"),
            format!("100644 tree {a}       -\tentries/x\0"),
            format!("040000 blob {a}       1\tentries/x\0"),
            format!("160000 blob {a}       1\tentries/x\0"),
            format!("100664 blob {a}       1\tentries/x\0"),
            format!("40000 tree {a}       -\tentries/x\0"),
            format!("100644 blob {a}       -\tentries/x\0"),
            format!("040000 tree {a}       0\tentries/x\0"),
            format!("160000 commit {a}       5\tentries/x\0"),
            format!("100644 blob {a}      +1\tentries/x\0"),
            format!("100644 blob {a}      -1\tentries/x\0"),
            format!("100644 blob {a}     1.5\tentries/x\0"),
            format!("100644 blob {a} 99999999999999999999\tentries/x\0"),
        ] {
            assert_eq!(tree_items(bad.as_bytes(), "entries/"), None, "{bad:?}");
        }
    }

    /// A tree item whose name has any characters git allows in a name.
    fn any_tree_item() -> impl Strategy<Value = TreeItem> {
        let name = prop_oneof![
            "[a-z0-9 ._-]{1,12}",
            "[^/\u{0}]{1,12}",
            "[a-z \n\t가é]{1,8}",
        ];
        let mode = prop::sample::select(TREE_MODES.map(|(_, _, mode)| mode).to_vec());
        let size = prop_oneof![0..10_000_000u64, any::<u64>()];
        (name, mode, "[0-9a-f]{40}", size).prop_map(|(name, mode, object, size)| TreeItem {
            name,
            mode,
            object: object.parse().unwrap(),
            size: (mode.kind() == ItemKind::Blob).then_some(size),
        })
    }

    /// `item` at `path` as `ls-tree -l -z` writes it.
    fn ls_tree_record(item: &TreeItem, path: &str) -> String {
        let &(mode, kind, _) = TREE_MODES
            .iter()
            .find(|&&(_, _, mode)| mode == item.mode)
            .unwrap();
        let size = item
            .size
            .map_or_else(|| "-".to_owned(), |size| size.to_string());
        format!("{mode} {kind} {} {size:>7}\t{path}\0", item.object)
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
    fn finds_the_message_of_missing_command_line_tools_only_at_the_start_of_a_line() {
        for found in [
            "xcrun: error: invalid active developer path (/Library/Developer/CommandLineTools)",
            "warning: x\nxcode-select: note: No developer tools were found, requesting install.",
        ] {
            assert!(developer_tools_missing(found.as_bytes()), "{found}");
        }
        for not_found in [
            "remote: xcrun: error: x",
            "xcode-select: error: tool 'xcodebuild' requires Xcode",
            "fatal: No developer tools",
        ] {
            assert!(
                !developer_tools_missing(not_found.as_bytes()),
                "{not_found}"
            );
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
        assert_eq!(sanitize_stderr(b"https://u\tp@h/x"), "https://***@h/x");
        for kept in ["git@host:x.git not found", "https://host/x.git not found"] {
            assert_eq!(sanitize_stderr(kept.as_bytes()), kept);
        }
        assert_eq!(redact_urls("://ahttps://u:pw@h/x"), "://ahttps://***@h/x");
        assert_eq!(
            sanitize_stderr(
                b"fatal: unable to access 'https://u:pa/ss@host/x.git/': URL rejected: Port number"
            ),
            "fatal: unable to access 'https://***@host/x.git/': URL rejected: Port number"
        );
        assert_eq!(
            sanitize_stderr(b"see https://u:p/a/s/s@host/x and https://v:w@h2"),
            "see https://***@host/x and https://***@h2"
        );
    }

    #[test]
    fn finds_user_info_only_in_http_urls() {
        for with in [
            "https://u:tok@github.com/u/r.git",
            "https://tok@github.com/u/r.git",
            "HTTP://u:pa/ss@host/r.git",
        ] {
            assert!(http_url_has_user_info(with), "{with}");
        }
        for without in [
            "https://github.com/u/.kumo.git",
            "ssh://git@github.com/u/r.git",
            "git@github.com:u/r.git",
            "/srv/remote.git",
            "file:///srv/r@x.git",
        ] {
            assert!(!http_url_has_user_info(without), "{without}");
        }
    }

    #[test]
    fn hides_everything_before_the_last_at_of_one_url() {
        for (url, shown) in [
            ("https://u:pa/ss@host/x.git", "https://***@host/x.git"),
            ("HTTP://tok@host", "HTTP://***@host"),
            ("ssh://u:pw@host/x.git", "ssh://***@host/x.git"),
            ("\"https://u:pa/ss@host/x\"", "\"https://***@host/x\""),
            (
                "git clone https://u:pw@host/x",
                "git clone https://***@host/x",
            ),
        ] {
            assert_eq!(redact_remote_url(url), shown);
        }
        for kept in [
            "https://github.com/you/.kumo.git",
            "git@host:x.git",
            "/srv/remote.git",
        ] {
            assert_eq!(redact_remote_url(kept), kept);
        }
    }

    #[test]
    fn replaces_control_characters_and_keeps_the_tail() {
        assert_eq!(sanitize_stderr(b"\x1b[31mred\r\n"), "?[31mred?");
        assert_eq!(sanitize_stderr("a\u{202e}b\u{2066}c".as_bytes()), "a?b?c");
        let many = (0..20)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let kept = sanitize_stderr(many.as_bytes());
        assert_eq!(kept.lines().count(), MAX_STDERR_LINES);
        assert!(kept.starts_with("…line 10") && kept.ends_with("line 19"));
        let long = "가".repeat(1000);
        let kept = sanitize_stderr(long.as_bytes());
        let tail = kept.strip_prefix(CUT_MARK).unwrap();
        assert!(kept.len() <= MAX_STDERR_BYTES && tail.chars().all(|c| c == '가'));
        let cut_before_a_space = format!("a {}", "b".repeat(MAX_STDERR_BYTES - 1));
        assert_eq!(
            sanitize_stderr(cut_before_a_space.as_bytes()),
            format!("…{}", "b".repeat(MAX_STDERR_BYTES - 3))
        );
        let exactly = "c".repeat(MAX_STDERR_BYTES);
        assert_eq!(sanitize_stderr(exactly.as_bytes()), exactly);
    }

    /// A line of error output of at most 90 bytes: lowercase text, control and bidi characters.
    fn short_stderr_line() -> impl Strategy<Value = String> {
        prop_oneof![
            2 => "[a-z0-9 .:/@'\"가é\t\u{1b}\u{202e}\u{2066}]{0,30}",
            1 => "[a-z \t\r\u{b}\u{c}\u{1b}\u{7f}\u{85}\u{202e}\u{2066}]{0,12}",
        ]
    }

    /// A [`short_stderr_line`] or a line of up to 3600 bytes.
    fn stderr_line() -> impl Strategy<Value = String> {
        prop_oneof![9 => short_stderr_line(), 1 => "가{0,1200}"]
    }

    /// At most [`MAX_STDERR_LINES`] lines of [`short_stderr_line`] without `://`: at most 909
    /// bytes, so [`sanitize_stderr`] cuts nothing.
    fn short_stderr_without_urls() -> impl Strategy<Value = String> {
        let line = short_stderr_line().prop_map(|mut line| {
            while line.contains("://") {
                line = line.replace("://", ":/");
            }
            line
        });
        prop::collection::vec(line, 0..=MAX_STDERR_LINES).prop_map(|lines| lines.join("\n"))
    }

    /// Up to 30 lines of [`stderr_line`].
    fn stderr_text() -> impl Strategy<Value = String> {
        prop::collection::vec(stderr_line(), 0..30).prop_map(|lines| lines.join("\n"))
    }

    /// A URL with credentials. The user starts with `USR` and the password with `PW`; no other
    /// generated text contains either. The two are separated by `:` or by a control character
    /// that is also whitespace.
    fn credential_url() -> impl Strategy<Value = String> {
        let user_info = (
            prop::option::of("USR[a-z0-9]{0,6}"),
            prop_oneof![
                5 => Just(":"),
                1 => Just("\t"),
                1 => Just("\u{b}"),
                1 => Just("\u{c}"),
                1 => Just("\r"),
                1 => Just("\u{85}"),
            ],
            "PW[A-Za-z0-9._~-]{2,6}@?[A-Za-z0-9._~-]{2,6}",
        )
            .prop_map(|(user, separator, password)| match user {
                Some(user) => format!("{user}{separator}{password}"),
                None => password,
            });
        (
            prop::sample::select(vec!["https", "ssh", "git", "HTTPS"]),
            user_info,
            "[a-z]{1,8}",
            prop::option::of(":[0-9]{1,5}"),
            prop::option::of("/[a-z0-9./]{0,10}"),
        )
            .prop_map(|(scheme, user_info, host, port, path)| {
                format!(
                    "{scheme}://{user_info}@{host}{}{}",
                    port.unwrap_or_default(),
                    path.unwrap_or_default()
                )
            })
    }

    /// At most [`MAX_STDERR_LINES`] pieces, each a [`short_stderr_line`] or a [`credential_url`],
    /// some quoted, and each followed by a space or a newline: at most [`MAX_STDERR_LINES`] lines
    /// and 910 bytes, so [`sanitize_stderr`] cuts nothing.
    fn text_with_urls() -> impl Strategy<Value = String> {
        let piece = prop_oneof![
            2 => short_stderr_line(),
            1 => credential_url(),
            1 => credential_url().prop_map(|url| format!("'{url}'")),
        ];
        let separator = prop_oneof![Just(" "), Just("\n")];
        prop::collection::vec((piece, separator), 0..=MAX_STDERR_LINES).prop_map(|pieces| {
            pieces
                .into_iter()
                .map(|(piece, separator)| piece + separator)
                .collect()
        })
    }

    /// Error output of any kind: arbitrary bytes, lines, lines with URLs, or lines with URLs
    /// followed by lines that may be long enough to cut the URLs.
    fn any_stderr() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            prop::collection::vec(any::<u8>(), 0..3000),
            stderr_text().prop_map(String::into_bytes),
            text_with_urls().prop_map(String::into_bytes),
            (text_with_urls(), stderr_text())
                .prop_map(|(urls, lines)| (urls + "\n" + &lines).into_bytes()),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn tree_items_read_back_what_git_writes(
            items in prop::collection::vec(any_tree_item(), 0..8),
            dir_prefix in prop::sample::select(vec!["", "entries/", "a b/c\n/"]),
        ) {
            let out: String = items
                .iter()
                .map(|item| ls_tree_record(item, &format!("{dir_prefix}{}", item.name)))
                .collect();
            prop_assert_eq!(tree_items(out.as_bytes(), dir_prefix), Some(items));
        }

        #[test]
        fn sanitized_stderr_is_printable_bounded_trimmed_and_stable(stderr in any_stderr()) {
            let out = sanitize_stderr(&stderr);
            prop_assert_eq!(printable(&out), out.clone());
            prop_assert!(out.lines().count() <= MAX_STDERR_LINES, "{out:?}");
            prop_assert!(out.len() <= MAX_STDERR_BYTES, "{}", out.len());
            prop_assert_eq!(out.trim(), out.as_str());
            prop_assert_eq!(sanitize_stderr(out.as_bytes()), out);
        }

        #[test]
        fn sanitized_stderr_hides_users_and_passwords_in_urls(text in text_with_urls()) {
            prop_assert!(
                text.lines().count() <= MAX_STDERR_LINES && text.len() <= MAX_STDERR_BYTES,
                "{text:?}"
            );
            let out = sanitize_stderr(text.as_bytes());
            prop_assert!(!out.contains("USR") && !out.contains("PW"), "{text:?} -> {out:?}");
        }

        #[test]
        fn short_stderr_without_urls_is_only_made_printable_and_trimmed(
            stderr in short_stderr_without_urls(),
        ) {
            let expected = printable(&stderr);
            prop_assert_eq!(sanitize_stderr(stderr.as_bytes()), expected.trim());
        }

        #[test]
        fn a_long_line_without_spaces_keeps_all_but_a_split_character(
            line in "[a-z0-9.:@가é]{700,2500}",
        ) {
            let out = sanitize_stderr(line.as_bytes());
            if line.len() > MAX_STDERR_BYTES {
                prop_assert!(out.len() >= MAX_STDERR_BYTES - 3, "{}", out.len());
                prop_assert!(line.ends_with(out.strip_prefix(CUT_MARK).unwrap()));
            } else {
                prop_assert_eq!(out, line);
            }
        }

        #[test]
        fn redacting_urls_twice_changes_nothing_more(
            text in prop_oneof![
                any::<String>(),
                "[a-z:/@ '\"\t]{0,40}",
                text_with_urls(),
            ],
        ) {
            let once = redact_urls(&text);
            prop_assert_eq!(redact_urls(&once), once);
        }
    }
}

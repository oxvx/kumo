//! Paths under the home directory and reading the files they name.

use std::fmt;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::env::{Paths, ROOT_NAME};
use crate::error::printable;
use crate::fs::{O_NOFOLLOW_ANY, Permissions, atomic};
use crate::{Error, Result};

/// Largest home file kumo reads, in bytes.
pub const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Why a home path that leads into the folder of kumo or the data repository is refused.
const INTO_ROOT: &str = "points into ~/.kumo";

/// `O_NONBLOCK` from macOS `<fcntl.h>`. Opening a FIFO with it does not wait for a writer.
const O_NONBLOCK: i32 = 0x0004;

/// A path under the home directory in `~/...` form.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HomePath(String);

impl HomePath {
    /// The whole path, `~/` included.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The part after `~/`.
    pub fn relative_to_home(&self) -> &str {
        &self.0[2..]
    }

    /// The path with `~` replaced by `home`.
    pub fn expand(&self, home: &Path) -> PathBuf {
        home.join(self.relative_to_home())
    }

    /// The path with ASCII letters lowercased, for comparing paths without ASCII case. Other
    /// letters keep their case.
    pub(crate) fn folded(&self) -> String {
        self.0.to_ascii_lowercase()
    }
}

impl FromStr for HomePath {
    type Err = Error;

    fn from_str(path: &str) -> Result<Self> {
        let reason = match path.strip_prefix("~/") {
            None => Some("must start with ~/"),
            Some(rest) if rest.chars().any(char::is_control) => {
                Some("contains a control character")
            }
            Some(rest) if rest.split('/').any(|s| matches!(s, "" | "." | "..")) => {
                Some("has an empty, '.' or '..' segment")
            }
            Some(rest)
                if rest
                    .split('/')
                    .next()
                    .is_some_and(|s| s.to_lowercase() == ROOT_NAME) =>
            {
                Some("is inside ~/.kumo")
            }
            Some(_) => None,
        };
        match reason {
            Some(reason) => Err(Error::InvalidHomePath {
                path: path.to_owned(),
                reason,
            }),
            None => Ok(Self(path.to_owned())),
        }
    }
}

impl TryFrom<String> for HomePath {
    type Error = Error;

    fn try_from(path: String) -> Result<Self> {
        path.parse()
    }
}

impl From<HomePath> for String {
    fn from(path: HomePath) -> Self {
        path.0
    }
}

/// The path made [`printable`]; [`HomePath::as_str`] is the path as it is.
impl fmt::Display for HomePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&printable(&self.0))
    }
}

/// Names one file on one device, whatever path leads to it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FileId {
    dev: u64,
    ino: u64,
}

impl FileId {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
        }
    }
}

/// A home file and its metadata, all taken from one open file. `Debug` shows the length of the
/// contents, never the contents.
pub struct HomeFile {
    pub bytes: Vec<u8>,
    /// The target's mode bits.
    pub permissions: Permissions,
    pub file_id: FileId,
}

impl fmt::Debug for HomeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeFile")
            .field("len", &self.bytes.len())
            .field("permissions", &self.permissions)
            .field("file_id", &self.file_id)
            .finish()
    }
}

/// Reads the file `path` finally names, following symlinks in it and in its directories. Only a
/// regular file of at most [`MAX_FILE_BYTES`] bytes outside the folder of kumo and the data
/// repository is read.
pub fn read_home_file(path: &HomePath, home: &Path, paths: &Paths) -> Result<HomeFile> {
    let expanded = path.expand(home);
    let real = match std::fs::canonicalize(&expanded) {
        Ok(real) => real,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Err(Error::HomeFileMissing {
                path: path.to_string(),
            });
        }
        Err(e) => return Err(unreadable(path)(e)),
    };
    if is_kumos(&real, paths)? {
        return Err(Error::InvalidHomePath {
            path: path.to_string(),
            reason: INTO_ROOT,
        });
    }
    let metadata = std::fs::metadata(&real).map_err(unreadable(path))?;
    if !metadata.is_file() {
        return Err(Error::NotAFile { path: real });
    }
    // Refuses a symlink or a non-file that replaced `real` after the checks above.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW_ANY)
        .open(&real)
        .map_err(unreadable(path))?;
    let metadata = file.metadata().map_err(unreadable(path))?;
    if !metadata.is_file() {
        return Err(Error::NotAFile { path: real });
    }
    let too_large = || Error::HomeFileTooLarge {
        path: path.to_string(),
        limit: MAX_FILE_BYTES,
    };
    if metadata.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable(path))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_FILE_BYTES) {
        return Err(too_large());
    }
    let mode = metadata.mode() & 0o777;
    let permissions = u16::try_from(mode)
        .map_err(|_| Error::InvalidPermissions(format!("{mode:o}")))
        .and_then(Permissions::new)?;
    Ok(HomeFile {
        bytes,
        permissions,
        file_id: FileId::of(&metadata),
    })
}

/// Builds a `map_err` adapter that turns an I/O error reading `path` into
/// [`Error::HomeFileUnreadable`], with `permission denied` as the reason when the system refused.
fn unreadable(path: &HomePath) -> impl FnOnce(std::io::Error) -> Error {
    let path = path.to_string();
    move |e| Error::HomeFileUnreadable {
        path,
        reason: if e.kind() == ErrorKind::PermissionDenied {
            "permission denied".to_owned()
        } else {
            e.to_string()
        },
    }
}

/// Replaces the file `path` finally names with `bytes` and mode `permissions`, as [`atomic::write`]
/// does. Refuses a target that [`check_write_target`] refuses, including one reached through a
/// symlinked directory.
pub fn write_home_file(
    path: &HomePath,
    home: &Path,
    paths: &Paths,
    bytes: &[u8],
    permissions: Permissions,
) -> Result<()> {
    check_write_target(path, home, paths)?;
    atomic::write(&path.expand(home), bytes, permissions, &paths.tmp)
}

/// Checks that writing `path` would not write inside the folder of kumo or the data repository.
///
/// The file `path` finally names, or when that does not exist yet, its nearest existing directory,
/// must be outside both. A `..` in the missing part after that directory is refused.
pub fn check_write_target(path: &HomePath, home: &Path, paths: &Paths) -> Result<()> {
    let refuse = |reason| Error::InvalidHomePath {
        path: path.to_string(),
        reason,
    };
    let target = atomic::resolve_target(&path.expand(home))?;
    let existing = target
        .ancestors()
        .find(|ancestor| std::fs::symlink_metadata(ancestor).is_ok())
        .unwrap_or(&target);
    let missing = target.strip_prefix(existing).unwrap_or(Path::new(""));
    if missing.components().any(|c| c == Component::ParentDir) {
        return Err(refuse("links to '..' inside a missing directory"));
    }
    let real = std::fs::canonicalize(existing).map_err(Error::io("resolve", existing))?;
    if is_kumos(&real, paths)? {
        return Err(refuse(INTO_ROOT));
    }
    Ok(())
}

/// [`read_home_file`], except that a missing file is `None`.
pub fn read_home_file_if_present(
    path: &HomePath,
    home: &Path,
    paths: &Paths,
) -> Result<Option<HomeFile>> {
    match read_home_file(path, home, paths) {
        Ok(file) => Ok(Some(file)),
        Err(Error::HomeFileMissing { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The id of the file `path` finally names. `None` when it cannot be inspected.
pub fn file_id_of(path: &Path) -> Option<FileId> {
    std::fs::metadata(path)
        .ok()
        .map(|metadata| FileId::of(&metadata))
}

/// Whether `real` is in the folder of kumo or in the data repository, which a symlink may put
/// elsewhere.
fn is_kumos(real: &Path, paths: &Paths) -> Result<bool> {
    Ok(is_inside(real, &paths.root)? || is_inside(real, &paths.repo)?)
}

/// Whether `dir` is `real` or one of its ancestors, compared by device and inode. `false` when
/// `dir` does not exist.
fn is_inside(real: &Path, dir: &Path) -> Result<bool> {
    let id = match std::fs::metadata(dir) {
        Ok(metadata) => FileId::of(&metadata),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Error::io("inspect", dir)(e)),
    };
    Ok(real
        .ancestors()
        .any(|ancestor| file_id_of(ancestor) == Some(id)))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::mpsc;
    use std::time::Duration;

    use proptest::prelude::*;
    use proptest::sample::Index;
    use proptest::test_runner::TestCaseError;

    use super::*;

    /// A home directory with an empty `.kumo` directory.
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join(ROOT_NAME)).unwrap();
            Self { dir }
        }

        fn path(&self) -> &Path {
            self.dir.path()
        }

        fn paths(&self) -> Paths {
            Paths::new(self.path())
        }

        fn write(&self, rel: &str, bytes: &[u8], mode: u32) {
            let path = self.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, bytes).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }

        fn link(&self, rel: &str, target: &str) {
            symlink(target, self.path().join(rel)).unwrap();
        }

        fn read(&self, rel: &str) -> Result<HomeFile> {
            let path: HomePath = format!("~/{rel}").parse().unwrap();
            read_home_file(&path, self.path(), &self.paths())
        }

        /// Writes `~/<rel>` with [`write_home_file`].
        fn write_with_kumo(&self, rel: &str, bytes: &[u8], mode: u16) -> Result<()> {
            let path: HomePath = format!("~/{rel}").parse().unwrap();
            write_home_file(
                &path,
                self.path(),
                &self.paths(),
                bytes,
                Permissions::new(mode).unwrap(),
            )
        }

        fn mode(&self, rel: &str) -> u32 {
            std::fs::metadata(self.path().join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        }
    }

    #[test]
    fn reads_contents_and_mode() {
        let home = Home::new();
        home.write("f", b"data", 0o640);
        let file = home.read("f").unwrap();
        assert_eq!(file.bytes, b"data");
        assert_eq!(file.permissions.mode(), 0o640);
        assert_eq!(Some(file.file_id), file_id_of(&home.path().join("f")));
    }

    #[test]
    fn follows_symlinks_to_the_target_and_its_mode() {
        let home = Home::new();
        home.write("real/dir/f", b"data", 0o600);
        home.link("l2", "real/dir/f");
        home.link("l1", "l2");
        home.link("d", "real/dir");
        for rel in ["l1", "d/f"] {
            let file = home.read(rel).unwrap();
            assert_eq!(file.bytes, b"data", "{rel}");
            assert_eq!(file.permissions.mode(), 0o600, "{rel}");
        }
    }

    #[test]
    fn missing_files_and_broken_links_are_missing() {
        let home = Home::new();
        home.link("broken", "nowhere");
        home.write("file", b"", 0o600);
        for rel in ["nope", "broken", "file/below"] {
            assert!(
                matches!(home.read(rel), Err(Error::HomeFileMissing { .. })),
                "{rel}"
            );
        }
    }

    #[test]
    fn only_regular_files_are_read() {
        let home = Home::new();
        std::fs::create_dir(home.path().join("dir")).unwrap();
        let fifo = home.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(matches!(home.read("dir"), Err(Error::NotAFile { .. })));
        let _socket = std::os::unix::net::UnixListener::bind(home.path().join("sock")).unwrap();
        assert!(matches!(home.read("sock"), Err(Error::NotAFile { .. })));

        let (tx, rx) = mpsc::channel();
        let home_dir = home.path().to_path_buf();
        let paths = home.paths();
        std::thread::spawn(move || {
            let path: HomePath = "~/fifo".parse().unwrap();
            let result = read_home_file(&path, &home_dir, &paths);
            tx.send(matches!(result, Err(Error::NotAFile { .. })))
                .unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    }

    #[test]
    fn files_over_the_limit_are_rejected() {
        let home = Home::new();
        let limit = usize::try_from(MAX_FILE_BYTES).unwrap();
        home.write("max", &vec![b'x'; limit], 0o600);
        home.write("over", &vec![b'x'; limit + 1], 0o600);
        assert_eq!(home.read("max").unwrap().bytes.len(), limit);
        assert!(matches!(
            home.read("over"),
            Err(Error::HomeFileTooLarge { .. })
        ));
    }

    #[test]
    fn links_into_the_folder_of_kumo_are_rejected() {
        let home = Home::new();
        for rel in ["repo/kumo.toml", "config.toml", "backups/x/.zshrc"] {
            home.write(&format!(".kumo/{rel}"), b"kumo's\n", 0o600);
        }
        home.link("file", ".kumo/repo/kumo.toml");
        home.link("config", ".kumo/config.toml");
        home.link("backup", ".kumo/backups/x/.zshrc");
        home.link("dir", ".kumo");
        for rel in ["file", "config", "backup", "dir/config.toml"] {
            assert!(
                matches!(
                    home.read(rel),
                    Err(Error::InvalidHomePath { reason, .. }) if reason == INTO_ROOT
                ),
                "{rel}"
            );
        }

        home.link("cased", ".KUMO/config.toml");
        let case_insensitive = home.path().join(".KUMO").exists();
        let result = home.read("cased");
        if case_insensitive {
            assert!(matches!(result, Err(Error::InvalidHomePath { .. })));
        } else {
            assert!(matches!(result, Err(Error::HomeFileMissing { .. })));
        }
    }

    #[test]
    fn a_data_repository_linked_elsewhere_is_neither_read_nor_written() {
        let home = Home::new();
        home.write("data/kumo.toml", b"format = 1\n", 0o600);
        home.link(".kumo/repo", "../data");
        assert!(matches!(
            home.read("data/kumo.toml"),
            Err(Error::InvalidHomePath { .. })
        ));
        for rel in ["data/kumo.toml", "data/new"] {
            assert!(
                matches!(
                    home.write_with_kumo(rel, b"x", 0o600),
                    Err(Error::InvalidHomePath { .. })
                ),
                "{rel}"
            );
        }
        let manifest = home.path().join("data/kumo.toml");
        assert_eq!(std::fs::read(manifest).unwrap(), b"format = 1\n");
        assert!(!home.path().join("data/new").exists());
    }

    #[test]
    fn debug_hides_the_contents() {
        let home = Home::new();
        home.write("secret", b"hunter2", 0o600);
        let shown = format!("{:?}", home.read("secret").unwrap());
        assert!(
            !shown.contains("hunter2") && shown.contains("len: 7"),
            "{shown}"
        );
    }

    #[test]
    fn hard_links_share_a_file_id() {
        let home = Home::new();
        home.write("a", b"x", 0o600);
        std::fs::hard_link(home.path().join("a"), home.path().join("b")).unwrap();
        let a = home.read("a").unwrap();
        assert_eq!(file_id_of(&home.path().join("b")), Some(a.file_id));
        assert_eq!(file_id_of(&home.path().join("missing")), None);
    }

    #[test]
    fn home_path_rules() {
        for ok in [
            "~/a",
            "~/.ssh/config",
            "~/dir/.env",
            "~/.kumorc",
            "~/a/.kumo",
        ] {
            assert!(ok.parse::<HomePath>().is_ok(), "{ok}");
        }
        for bad in [
            "~",
            "~/",
            "/abs",
            "a",
            "~/a//b",
            "~/a/",
            "~/./a",
            "~/a/../b",
            "~/..",
            "~/../x",
            "~/a\0b",
            "~/a\nb",
            "~/a\tb",
            "~/a\u{1b}[31m",
            "~/a\u{7f}",
            "~/a\u{85}",
            "~/.kumo",
            "~/.kumo/x",
            "~/.KUMO/x",
            "~/.Kumo",
            "~/.\u{212A}umo/x",
        ] {
            assert!(bad.parse::<HomePath>().is_err(), "{bad:?}");
        }
        for (path, expected) in [
            ("~/.KUMO/x", "is inside ~/.kumo"),
            ("~/a/../b", "has an empty, '.' or '..' segment"),
            ("~/a\nb", "contains a control character"),
        ] {
            assert!(
                matches!(
                    path.parse::<HomePath>(),
                    Err(Error::InvalidHomePath { reason, .. }) if reason == expected
                ),
                "{path}"
            );
        }
    }

    #[test]
    fn a_home_path_shows_direction_marks_as_question_marks() {
        let path: HomePath = "~/a\u{202e}b".parse().unwrap();
        assert_eq!(path.to_string(), "~/a?b");
        assert_eq!(path.as_str(), "~/a\u{202e}b");
    }

    #[test]
    fn folded_lowercases_only_ascii_letters() {
        let folded = |p: &str| p.parse::<HomePath>().unwrap().folded();
        assert_eq!(folded("~/.Config/Git/CONFIG"), "~/.config/git/config");
        assert_eq!(folded("~/.config"), "~/.config");
        assert_eq!(folded("~/Ä/É"), "~/Ä/É");
    }

    #[test]
    fn errors_escape_control_characters() {
        let err = "~/a\u{1b}[31m\n".parse::<HomePath>().unwrap_err();
        let shown = err.to_string();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(shown.contains(r"~/a\u{1b}[31m\n"), "{shown}");
    }

    #[test]
    fn writes_new_and_existing_files_with_the_given_mode() {
        let home = Home::new();
        home.write_with_kumo("new/dir/f", b"one", 0o640).unwrap();
        assert_eq!(
            std::fs::read(home.path().join("new/dir/f")).unwrap(),
            b"one"
        );
        assert_eq!(home.mode("new/dir/f"), 0o640);
        assert_eq!(home.mode("new/dir"), 0o700);
        assert_eq!(home.mode("new"), 0o700);

        home.write("old", b"before", 0o644);
        home.write_with_kumo("old", b"after", 0o600).unwrap();
        assert_eq!(std::fs::read(home.path().join("old")).unwrap(), b"after");
        assert_eq!(home.mode("old"), 0o600);
    }

    #[test]
    fn writes_through_symlinks_and_keeps_them() {
        let home = Home::new();
        home.write("real/target", b"before", 0o600);
        home.link("link", "real/target");
        home.link("chain", "link");
        home.write_with_kumo("chain", b"after", 0o600).unwrap();
        assert_eq!(
            std::fs::read(home.path().join("real/target")).unwrap(),
            b"after"
        );
        for link in ["link", "chain"] {
            let metadata = std::fs::symlink_metadata(home.path().join(link)).unwrap();
            assert!(metadata.file_type().is_symlink(), "{link}");
        }
    }

    #[test]
    fn refuses_targets_in_the_folder_of_kumo() {
        let home = Home::new();
        home.write(".kumo/config.toml", b"machine = \"A\"\n", 0o600);
        home.link("file_link", ".kumo/config.toml");
        home.link("new_link", ".kumo/new");
        home.link("dir_link", ".kumo");
        for rel in [
            "file_link",
            "new_link",
            "dir_link/config.toml",
            "dir_link/sub/new",
        ] {
            assert!(
                matches!(
                    home.write_with_kumo(rel, b"x", 0o600),
                    Err(Error::InvalidHomePath { .. })
                ),
                "{rel}"
            );
        }
        assert_eq!(
            std::fs::read(home.path().join(".kumo/config.toml")).unwrap(),
            b"machine = \"A\"\n"
        );
        assert!(!home.path().join(".kumo/new").exists());
        assert!(!home.path().join(".kumo/sub").exists());
    }

    #[test]
    fn a_dot_dot_inside_a_missing_directory_is_refused() {
        let home = Home::new();
        home.write(".kumo/kumo.toml", b"format = 1\n", 0o600);
        home.link("sneaky", "missing/../.kumo/kumo.toml");
        assert!(matches!(
            home.write_with_kumo("sneaky", b"x", 0o600),
            Err(Error::InvalidHomePath { .. })
        ));
        assert!(!home.path().join("missing").exists());
        assert_eq!(
            std::fs::read(home.path().join(".kumo/kumo.toml")).unwrap(),
            b"format = 1\n"
        );

        std::fs::create_dir(home.path().join("dotfiles")).unwrap();
        std::fs::create_dir(home.path().join("config")).unwrap();
        home.link("config/zshrc", "../dotfiles/zshrc");
        home.write_with_kumo("config/zshrc", b"z", 0o600).unwrap();
        assert_eq!(
            std::fs::read(home.path().join("dotfiles/zshrc")).unwrap(),
            b"z"
        );
    }

    #[test]
    fn a_missing_file_reads_as_none() {
        let home = Home::new();
        let path: HomePath = "~/missing".parse().unwrap();
        let paths = home.paths();
        assert!(
            read_home_file_if_present(&path, home.path(), &paths)
                .unwrap()
                .is_none()
        );
        home.write("dir/f", b"x", 0o600);
        let dir: HomePath = "~/dir".parse().unwrap();
        assert!(read_home_file_if_present(&dir, home.path(), &paths).is_err());
    }

    #[test]
    fn refuses_to_replace_a_directory() {
        let home = Home::new();
        std::fs::create_dir(home.path().join("dir")).unwrap();
        assert!(matches!(
            home.write_with_kumo("dir", b"x", 0o600),
            Err(Error::NotAFile { .. })
        ));
    }

    #[test]
    fn expands_the_tilde() {
        let path: HomePath = "~/.ssh/config".parse().unwrap();
        assert_eq!(path.as_str(), "~/.ssh/config");
        assert_eq!(path.relative_to_home(), ".ssh/config");
        assert_eq!(
            path.expand(Path::new("/home/user")),
            Path::new("/home/user/.ssh/config")
        );
    }

    /// A segment at the edges of the rules: empty, dots, the folder of kumo in some case,
    /// printable text, or a control character.
    fn edge_segment() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => prop::sample::select(vec![
                "", ".", "..", ".kumo", ".KuMo", ".\u{212A}umo", ".kumo-mine", "~", " ", "가", "é",
            ])
            .prop_map(str::to_owned),
            3 => "[a-zA-Z0-9._ ~\\\\-]{1,8}",
            2 => "\\PC{1,6}",
            1 => "\\p{Cc}",
        ]
    }

    /// [`edge_segment`]s joined with `/` after `~/`, `~`, `/`, nothing or `~//`.
    fn edge_path() -> impl Strategy<Value = String> {
        (
            prop::sample::select(vec!["~/", "~", "/", "", "~//"]),
            prop::collection::vec(edge_segment(), 0..5),
        )
            .prop_map(|(prefix, segments)| format!("{prefix}{}", segments.join("/")))
    }

    /// A segment accepted in any position.
    fn accepted_segment() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => "[^/\\p{Cc}]{1,8}",
            1 => prop::sample::select(vec![
                ".kumo", ".KuMo", ".kumo-mine", ".kumorc", "~", " ", "...", "가", "é",
            ])
            .prop_map(str::to_owned),
        ]
        .prop_filter("'.' and '..' are refused", |s| s != "." && s != "..")
    }

    /// One to four accepted segments, the first not the folder of kumo in any case.
    fn accepted_segments() -> impl Strategy<Value = Vec<String>> {
        prop::collection::vec(accepted_segment(), 1..5)
            .prop_filter("the first segment is not the folder of kumo", |segments| {
                segments[0].to_lowercase() != ROOT_NAME
            })
    }

    /// A path `HomePath` accepts.
    fn accepted_path() -> impl Strategy<Value = String> {
        accepted_segments().prop_map(|segments| format!("~/{}", segments.join("/")))
    }

    /// An accepted path with exactly one defect: no `~/` at the start, a control character, an
    /// empty, `.` or `..` segment, a `/` at the end, or the folder of kumo as the first segment.
    fn refused_path() -> impl Strategy<Value = String> {
        prop_oneof![
            (
                accepted_segments(),
                prop::sample::select(vec!["", "/", "~", "./", "~\\"]),
            )
                .prop_map(|(segments, prefix)| format!("{prefix}{}", segments.join("/")))
                .prop_filter("the path still starts with ~/", |path| {
                    !path.starts_with("~/")
                }),
            (accepted_path(), any::<Index>(), "\\p{Cc}").prop_map(|(path, at, control)| {
                let mut chars: Vec<char> = path.chars().collect();
                chars.insert(at.index(chars.len() + 1), control.chars().next().unwrap());
                chars.into_iter().collect()
            }),
            (
                accepted_segments(),
                any::<Index>(),
                prop::sample::select(vec!["", ".", ".."]),
            )
                .prop_map(|(mut segments, at, bad)| {
                    segments.insert(at.index(segments.len() + 1), bad.to_owned());
                    format!("~/{}", segments.join("/"))
                }),
            accepted_path().prop_map(|path| path + "/"),
            (accepted_segments(), "\\.[kK\u{212A}][uU][mM][oO]").prop_map(
                |(mut segments, root)| {
                    segments.insert(0, root);
                    format!("~/{}", segments.join("/"))
                }
            ),
        ]
    }

    /// `path` parsed, or a test failure when it is refused.
    fn accepted(path: &str) -> Result<HomePath, TestCaseError> {
        path.parse()
            .map_err(|e| TestCaseError::fail(format!("{path:?}: {e}")))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn home_path_parsing_never_panics_and_errors_show_no_control_characters(
            path in prop_oneof![edge_path(), any::<String>()],
        ) {
            if let Err(e) = path.parse::<HomePath>() {
                let shown = e.to_string();
                prop_assert!(!shown.chars().any(char::is_control), "{shown:?}");
            }
        }

        #[test]
        fn an_accepted_home_path_keeps_its_text(path in accepted_path()) {
            let parsed = accepted(&path)?;
            prop_assert_eq!(parsed.as_str(), path.as_str());
            prop_assert_eq!(parsed.to_string(), printable(&path));
            prop_assert_eq!(String::from(parsed.clone()), path.as_str());
            prop_assert_eq!(accepted(parsed.as_str())?, parsed);
        }

        #[test]
        fn an_accepted_home_path_expands_below_home_outside_the_folder_of_kumo(
            path in accepted_path(),
        ) {
            let parsed = accepted(&path)?;
            let first = parsed.relative_to_home().split('/').next().unwrap();
            prop_assert_ne!(first.to_lowercase(), ROOT_NAME, "{:?}", path);
            let home = Path::new("/home/user");
            let expanded = parsed.expand(home);
            let below = expanded.strip_prefix(home);
            prop_assert_eq!(below.clone(), Ok(Path::new(parsed.relative_to_home())));
            prop_assert!(
                below.unwrap().components().all(|c| matches!(c, Component::Normal(_))),
                "{expanded:?}"
            );
            prop_assert_ne!(expanded.as_path(), home);
        }

        #[test]
        fn a_folded_home_path_parses_and_folds_to_itself(path in accepted_path()) {
            let folded = accepted(&path)?.folded();
            prop_assert_eq!(accepted(&folded)?.folded(), folded);
        }

        #[test]
        fn a_home_path_with_one_defect_is_refused(path in refused_path()) {
            prop_assert!(path.parse::<HomePath>().is_err(), "{path:?}");
        }
    }
}

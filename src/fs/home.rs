//! Paths under the home directory and reading the files they name.

use std::fmt;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Read as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::env::DATA_REPO_NAME;
use crate::fs::Permissions;
use crate::{Error, Result};

/// Largest home file kumo reads, in bytes.
pub const MAX_FILE_SIZE: u64 = 10 * 1024 * 1024;

/// `O_NONBLOCK` from macOS `<fcntl.h>`. Opening a FIFO with it does not wait for a writer.
const O_NONBLOCK: i32 = 0x0004;

/// `O_NOFOLLOW_ANY` from macOS `<fcntl.h>`: the open fails when any component of the path is a
/// symlink.
const O_NOFOLLOW_ANY: i32 = 0x2000_0000;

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
    pub fn relative(&self) -> &str {
        &self.0[2..]
    }

    /// The path with `~` replaced by `home`.
    pub fn expand(&self, home: &Path) -> PathBuf {
        home.join(self.relative())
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
                    .is_some_and(|s| s.eq_ignore_ascii_case(DATA_REPO_NAME)) =>
            {
                Some("is inside the data repository")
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

impl fmt::Display for HomePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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
    pub id: FileId,
}

impl fmt::Debug for HomeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeFile")
            .field("len", &self.bytes.len())
            .field("permissions", &self.permissions)
            .field("id", &self.id)
            .finish()
    }
}

/// Reads the file `path` finally names, following symlinks in it and in its directories. Only a
/// regular file of at most [`MAX_FILE_SIZE`] bytes outside `data_repo` is read.
pub fn read_home_file(path: &HomePath, home: &Path, data_repo: &Path) -> Result<HomeFile> {
    let expanded = path.expand(home);
    let real = match std::fs::canonicalize(&expanded) {
        Ok(real) => real,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Err(Error::HomeFileMissing {
                path: path.to_string(),
            });
        }
        Err(e) => return Err(Error::io("resolve", &expanded)(e)),
    };
    if is_inside(&real, data_repo)? {
        return Err(Error::InvalidHomePath {
            path: path.to_string(),
            reason: "points into the data repository",
        });
    }
    let metadata = std::fs::metadata(&real).map_err(Error::io("inspect", &real))?;
    if !metadata.is_file() {
        return Err(Error::NotAFile { path: real });
    }
    // `real` has no symlinks, so a symlink found while opening it was put there after the checks
    // above; the opened file is checked again for the same reason.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK | O_NOFOLLOW_ANY)
        .open(&real)
        .map_err(Error::io("open", &real))?;
    let metadata = file.metadata().map_err(Error::io("inspect", &real))?;
    if !metadata.is_file() {
        return Err(Error::NotAFile { path: real });
    }
    let too_large = || Error::HomeFileTooLarge {
        path: path.to_string(),
    };
    if metadata.len() > MAX_FILE_SIZE {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_SIZE + 1)
        .read_to_end(&mut bytes)
        .map_err(Error::io("read", &real))?;
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX_FILE_SIZE) {
        return Err(too_large());
    }
    let mode = metadata.mode() & 0o777;
    let permissions = u16::try_from(mode)
        .map_err(|_| Error::InvalidPermissions(format!("{mode:o}")))
        .and_then(Permissions::new)?;
    Ok(HomeFile {
        bytes,
        permissions,
        id: FileId::of(&metadata),
    })
}

/// The id of the file `path` finally names. `None` when it cannot be inspected.
pub fn file_id(path: &Path) -> Option<FileId> {
    std::fs::metadata(path)
        .ok()
        .map(|metadata| FileId::of(&metadata))
}

/// Whether `data_repo` is `real` or one of its ancestors, compared by device and inode. `false`
/// when `data_repo` does not exist.
fn is_inside(real: &Path, data_repo: &Path) -> Result<bool> {
    let repo = match std::fs::metadata(data_repo) {
        Ok(metadata) => FileId::of(&metadata),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(Error::io("inspect", data_repo)(e)),
    };
    Ok(real
        .ancestors()
        .any(|ancestor| file_id(ancestor) == Some(repo)))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A home directory with an empty `.kumo` directory.
    struct Home {
        dir: tempfile::TempDir,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir(dir.path().join(DATA_REPO_NAME)).unwrap();
            Self { dir }
        }

        fn path(&self) -> &Path {
            self.dir.path()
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
            read_home_file(&path, self.path(), &self.path().join(DATA_REPO_NAME))
        }
    }

    #[test]
    fn reads_contents_and_mode() {
        let home = Home::new();
        home.write("f", b"data", 0o640);
        let file = home.read("f").unwrap();
        assert_eq!(file.bytes, b"data");
        assert_eq!(file.permissions.mode(), 0o640);
        assert_eq!(Some(file.id), file_id(&home.path().join("f")));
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
        std::thread::spawn(move || {
            let path: HomePath = "~/fifo".parse().unwrap();
            let result = read_home_file(&path, &home_dir, &home_dir.join(DATA_REPO_NAME));
            tx.send(matches!(result, Err(Error::NotAFile { .. })))
                .unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap());
    }

    #[test]
    fn files_over_the_limit_are_rejected() {
        let home = Home::new();
        let limit = usize::try_from(MAX_FILE_SIZE).unwrap();
        home.write("max", &vec![b'x'; limit], 0o600);
        home.write("over", &vec![b'x'; limit + 1], 0o600);
        assert_eq!(home.read("max").unwrap().bytes.len(), limit);
        assert!(matches!(
            home.read("over"),
            Err(Error::HomeFileTooLarge { .. })
        ));
    }

    #[test]
    fn links_into_the_data_repository_are_rejected() {
        let home = Home::new();
        home.write(".kumo/kumo.toml", b"format = 1\n", 0o600);
        home.link("file", ".kumo/kumo.toml");
        home.link("dir", ".kumo");
        for rel in ["file", "dir/kumo.toml"] {
            assert!(
                matches!(
                    home.read(rel),
                    Err(Error::InvalidHomePath { reason, .. })
                        if reason == "points into the data repository"
                ),
                "{rel}"
            );
        }

        home.link("cased", ".KUMO/kumo.toml");
        let case_insensitive = home.path().join(".KUMO").exists();
        let result = home.read("cased");
        if case_insensitive {
            assert!(matches!(result, Err(Error::InvalidHomePath { .. })));
        } else {
            assert!(matches!(result, Err(Error::HomeFileMissing { .. })));
        }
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
        assert_eq!(file_id(&home.path().join("b")), Some(a.id));
        assert_eq!(file_id(&home.path().join("missing")), None);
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
        ] {
            assert!(bad.parse::<HomePath>().is_err(), "{bad:?}");
        }
        for (path, expected) in [
            ("~/.KUMO/x", "is inside the data repository"),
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
    fn errors_escape_control_characters() {
        let err = "~/a\u{1b}[31m\n".parse::<HomePath>().unwrap_err();
        let shown = err.to_string();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(shown.contains(r"~/a\u{1b}[31m\n"), "{shown}");
    }

    #[test]
    fn expands_the_tilde() {
        let path: HomePath = "~/.ssh/config".parse().unwrap();
        assert_eq!(path.as_str(), "~/.ssh/config");
        assert_eq!(path.relative(), ".ssh/config");
        assert_eq!(
            path.expand(Path::new("/home/user")),
            Path::new("/home/user/.ssh/config")
        );
    }
}

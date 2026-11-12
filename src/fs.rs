//! Local files: permissions, directories, atomic writes, home paths and the process lock.
//!
//! Inside this module `fs` means this module; the standard library is always `std::fs`.

pub mod atomic;
pub mod home;
pub mod lock;

use std::fmt;
use std::fs::{DirBuilder, File};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Unix permission bits, at most `0777`. Written as 4 octal digits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Permissions(u16);

impl Permissions {
    /// `0600`: read and write for the owner only.
    pub const PRIVATE: Self = Self(0o600);

    pub fn new(mode: u16) -> Result<Self> {
        if mode > 0o777 {
            return Err(Error::InvalidPermissions(format!("{mode:o}")));
        }
        Ok(Self(mode))
    }

    pub fn mode(&self) -> u16 {
        self.0
    }

    pub(crate) fn to_std(self) -> std::fs::Permissions {
        std::fs::Permissions::from_mode(u32::from(self.0))
    }
}

impl FromStr for Permissions {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let invalid = || Error::InvalidPermissions(s.to_owned());
        if !(3..=4).contains(&s.len()) || !s.bytes().all(|b| matches!(b, b'0'..=b'7')) {
            return Err(invalid());
        }
        let mode = u16::from_str_radix(s, 8).map_err(|_| invalid())?;
        Self::new(mode).map_err(|_| invalid())
    }
}

impl TryFrom<String> for Permissions {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<Permissions> for String {
    fn from(p: Permissions) -> Self {
        p.to_string()
    }
}

impl fmt::Display for Permissions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04o}", self.0)
    }
}

/// Creates `dir` and its missing ancestors with mode 0700. Existing directories are left as they
/// are.
pub fn create_private_dirs(dir: &Path) -> Result<()> {
    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    if let Some(up) = dir.parent() {
        create_private_dirs(up)?;
    }
    create_private_dir(dir)
}

/// Creates the single directory `dir` with mode 0700. An existing directory is left as it is.
fn create_private_dir(dir: &Path) -> Result<()> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => sync_dir(parent(dir)),
        Err(e) if e.kind() == ErrorKind::AlreadyExists && dir.is_dir() => Ok(()),
        Err(e) => Err(Error::io("create directory", dir)(e)),
    }
}

/// Reads a whole file. `None` when it does not exist.
pub fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io("read", path)(e)),
    }
}

/// The directory part of `path`, or `.` when it has none.
fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// Makes the entries of `dir` durable.
fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .map_err(Error::io("sync", dir))
}

/// The permission bits of `path`, following symlinks.
#[cfg(test)]
pub(crate) fn file_mode(path: &Path) -> u16 {
    let bits = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    u16::try_from(bits).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_of_a_bare_name_is_the_current_dir() {
        assert_eq!(parent(Path::new("file")), Path::new("."));
        assert_eq!(parent(Path::new("a/file")), Path::new("a"));
        assert_eq!(parent(Path::new("/file")), Path::new("/"));
    }

    #[test]
    fn a_file_in_the_way_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("f");
        std::fs::write(&file, b"").unwrap();
        for dir in [file.clone(), file.join("d")] {
            assert!(matches!(
                create_private_dirs(&dir),
                Err(Error::Io {
                    action: "create directory",
                    ..
                })
            ));
        }
    }

    #[test]
    fn permissions_rules() {
        assert_eq!("644".parse::<Permissions>().unwrap().to_string(), "0644");
        assert_eq!("0600".parse::<Permissions>().unwrap().mode(), 0o600);
        assert_eq!(Permissions::PRIVATE.to_string(), "0600");
        for bad in ["0888", "12", "01777", "4755", "0o644", "+644", ""] {
            assert!(bad.parse::<Permissions>().is_err(), "{bad}");
        }
        assert!(Permissions::new(0o1000).is_err());
    }

    #[test]
    fn creates_missing_dirs_private_and_keeps_existing() {
        let root = tempfile::tempdir().unwrap();
        let existing = root.path().join("a");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();

        create_private_dirs(&existing.join("b/c")).unwrap();
        assert_eq!(file_mode(&existing), 0o755);
        assert_eq!(file_mode(&existing.join("b")), 0o700);
        assert_eq!(file_mode(&existing.join("b/c")), 0o700);

        create_private_dirs(&existing.join("b/c")).unwrap();
    }

    #[test]
    fn read_optional_returns_none_only_for_a_missing_file() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("f");
        assert_eq!(read_optional(&file).unwrap(), None);
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(read_optional(&file).unwrap(), Some(b"x".to_vec()));
        assert!(matches!(
            read_optional(root.path()),
            Err(Error::Io { action: "read", .. })
        ));
    }
}

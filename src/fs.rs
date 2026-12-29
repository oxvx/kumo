//! Local files: permissions, directories, atomic writes, home paths, the folder of kumo and the
//! process lock.
//!
//! Inside this module `fs` means this module; the standard library is always `std::fs`.

pub mod atomic;
pub mod home;
pub mod lock;
pub mod root;

use std::fmt;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// `O_NOFOLLOW_ANY` from macOS `<fcntl.h>`: the open fails when any component of the path is a
/// symlink.
pub(crate) const O_NOFOLLOW_ANY: i32 = 0x2000_0000;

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
pub fn create_private_dir_all(dir: &Path) -> Result<()> {
    if dir.as_os_str().is_empty() || dir.is_dir() {
        return Ok(());
    }
    if let Some(up) = dir.parent() {
        create_private_dir_all(up)?;
    }
    create_private_dir(dir)
}

/// Creates the single directory `dir` with mode 0700. An existing directory is left as it is.
fn create_private_dir(dir: &Path) -> Result<()> {
    if create_new_private_dir(dir)? || dir.is_dir() {
        Ok(())
    } else {
        Err(Error::io("create directory", dir)(
            ErrorKind::AlreadyExists.into(),
        ))
    }
}

/// Creates the single directory `dir` with mode 0700; false when something is already there.
pub(crate) fn create_new_private_dir(dir: &Path) -> Result<bool> {
    match DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => sync_dir(parent(dir)).map(|()| true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(Error::io("create directory", dir)(e)),
    }
}

/// Creates each missing directory of `below`, a relative path of normal components, under `root`
/// with mode 0700, and returns the last one. Each one already there must be a directory and not a
/// symlink. `root` itself is not checked.
pub(crate) fn create_private_dirs_no_follow(root: &Path, below: &Path) -> Result<PathBuf> {
    let mut dir = root.to_path_buf();
    for component in below.components() {
        let Component::Normal(name) = component else {
            return Err(Error::io("create directory", below)(
                ErrorKind::InvalidInput.into(),
            ));
        };
        dir.push(name);
        create_private_dir_no_follow(&dir)?;
    }
    Ok(dir)
}

/// Creates the single directory `dir` with mode 0700. One already there must be a directory and
/// not a symlink.
fn create_private_dir_no_follow(dir: &Path) -> Result<()> {
    if create_new_private_dir(dir)? {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(dir).map_err(Error::io("inspect", dir))?;
    if meta.is_dir() {
        Ok(())
    } else {
        Err(Error::io("create directory", dir)(
            ErrorKind::NotADirectory.into(),
        ))
    }
}

/// Creates the file `path` with `bytes` and mode 0600. Nothing may be at `path`, and no component
/// of it may be a symlink. A file that cannot be written completely is removed.
pub(crate) fn create_private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(O_NOFOLLOW_ANY)
        .open(path)
        .map_err(Error::io("create", path))?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(path);
        return Err(Error::io("write", path)(e));
    }
    sync_dir(parent(path))
}

/// Whether anything, even a broken symlink, exists at `path`.
pub fn exists_no_follow(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::io("inspect", path)(e)),
    }
}

/// Removes the file at `path` unless nothing is there.
pub fn remove_file_if_present(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io("remove", path)(e)),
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

/// A new directory with mode 0700 that is deleted with everything in it when dropped, unless it has
/// been renamed.
#[derive(Debug)]
#[must_use = "dropping a PendingDir deletes the directory"]
pub struct PendingDir {
    path: PathBuf,
    kept: bool,
}

impl PendingDir {
    /// Creates `<prefix><16 hex>` in `parent`.
    pub fn create(parent: &Path, prefix: &str) -> Result<Self> {
        let random = getrandom::u64().map_err(Error::Random)?;
        let path = parent.join(format!("{prefix}{random:016x}"));
        DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(Error::io("create directory", &path))?;
        Ok(Self { path, kept: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Renames the directory to `target` and keeps it. An empty directory at `target` is replaced.
    pub fn rename_to(mut self, target: &Path) -> Result<()> {
        std::fs::rename(&self.path, target).map_err(Error::io("rename", target))?;
        self.kept = true;
        sync_dir(parent(target))
    }
}

impl Drop for PendingDir {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_dir_all(&self.path);
        }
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
pub(crate) fn sync_dir(dir: &Path) -> Result<()> {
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

/// The names in the folder `dir`, sorted.
#[cfg(test)]
pub(crate) fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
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
                create_private_dir_all(&dir),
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

        create_private_dir_all(&existing.join("b/c")).unwrap();
        assert_eq!(file_mode(&existing), 0o755);
        assert_eq!(file_mode(&existing.join("b")), 0o700);
        assert_eq!(file_mode(&existing.join("b/c")), 0o700);

        create_private_dir_all(&existing.join("b/c")).unwrap();
    }

    #[test]
    fn private_dirs_below_a_root_are_created_without_following_links() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let made = create_private_dirs_no_follow(&root, Path::new("a/b")).unwrap();
        assert_eq!(made, root.join("a/b"));
        assert_eq!(file_mode(&root.join("a")), 0o700);
        assert_eq!(file_mode(&made), 0o700);
        assert_eq!(
            create_private_dirs_no_follow(&root, Path::new("a/b")).unwrap(),
            made
        );
        assert!(!create_new_private_dir(&made).unwrap());

        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        std::fs::write(root.join("file"), b"").unwrap();
        for below in ["link", "link/c", "file", "file/c", "../x"] {
            assert!(
                matches!(
                    create_private_dirs_no_follow(&root, Path::new(below)),
                    Err(Error::Io { .. })
                ),
                "{below}"
            );
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn a_private_file_is_new_and_never_follows_a_link() {
        let root = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(root.path()).unwrap();
        let file = root.join("f");
        create_private_file(&file, b"x\n").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"x\n");
        assert_eq!(file_mode(&file), 0o600);
        assert!(matches!(
            create_private_file(&file, b"again"),
            Err(Error::Io {
                action: "create",
                ..
            })
        ));
        assert_eq!(std::fs::read(&file).unwrap(), b"x\n");

        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("g"), root.join("g")).unwrap();
        for path in [root.join("dir/g"), root.join("g")] {
            assert!(create_private_file(&path, b"y").is_err(), "{path:?}");
        }
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    }

    #[test]
    fn exists_no_follow_sees_broken_links() {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("link");
        assert!(!exists_no_follow(&link).unwrap());
        std::os::unix::fs::symlink("missing", &link).unwrap();
        assert!(exists_no_follow(&link).unwrap());
        let file = root.path().join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(matches!(
            exists_no_follow(&file.join("below")),
            Err(Error::Io { .. })
        ));
    }

    #[test]
    fn pending_dir_is_private_and_removed_unless_renamed() {
        let root = tempfile::tempdir().unwrap();
        let dropped = PendingDir::create(root.path(), ".p-").unwrap();
        let name = dropped.path().file_name().unwrap().to_str().unwrap();
        let hex = name.strip_prefix(".p-").unwrap();
        assert!(
            hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
            "{name}"
        );
        assert_eq!(file_mode(dropped.path()), 0o700);
        std::fs::write(dropped.path().join("inside"), b"x").unwrap();
        let path = dropped.path().to_path_buf();
        drop(dropped);
        assert!(!path.exists());

        let kept = PendingDir::create(root.path(), ".p-").unwrap();
        std::fs::write(kept.path().join("inside"), b"x").unwrap();
        let target = root.path().join("target");
        kept.rename_to(&target).unwrap();
        assert_eq!(std::fs::read(target.join("inside")).unwrap(), b"x");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn pending_dir_is_removed_when_the_rename_fails() {
        let root = tempfile::tempdir().unwrap();
        let busy = root.path().join("busy");
        std::fs::create_dir(&busy).unwrap();
        std::fs::write(busy.join("inside"), b"").unwrap();
        let dir = PendingDir::create(root.path(), ".p-").unwrap();
        let path = dir.path().to_path_buf();
        assert!(matches!(
            dir.rename_to(&busy),
            Err(Error::Io {
                action: "rename",
                ..
            })
        ));
        assert!(!path.exists());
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

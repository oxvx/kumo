//! Atomic file replacement.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::fs::{Permissions, create_private_dir, create_private_dir_all, parent, sync_dir};
use crate::{Error, Result};

/// Temporary files are named `<TEMP_PREFIX><16 hex><TEMP_SUFFIX>`.
pub(crate) const TEMP_PREFIX: &str = ".kumo-";
pub(crate) const TEMP_SUFFIX: &str = ".tmp";

/// Most symlinks followed from `path` before giving up.
const MAX_SYMLINK_HOPS: usize = 32;

/// Replaces the file at `path` with `contents` and mode `permissions`. Readers see either the old
/// file or the new one.
///
/// When `path` is a symlink, even a broken one, the file it finally points to is replaced and the
/// links are kept. Missing directories above that file are created with mode 0700. The new file is
/// a new inode, so hard links to the old file keep the old contents. When syncing the directory
/// fails after the replacement, the error is returned but the new contents are already in place.
pub fn write(path: &Path, contents: &[u8], permissions: Permissions) -> Result<()> {
    let target = resolve_target(path)?;
    let dir = parent(&target);
    create_private_dir_all(dir)?;
    TempFile::create(dir)?.write_and_replace(contents, permissions, &target)
}

/// [`write()`] with mode 0600, following symlinks, except that a missing directory above `path` is
/// an [`Error::Io`] instead of being created.
pub fn write_private_following_links(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = parent(path);
    if !dir.is_dir() {
        return Err(Error::io("find directory", dir)(ErrorKind::NotFound.into()));
    }
    write(path, contents, Permissions::PRIVATE)
}

/// Replaces the file at `path` with `contents` and mode 0600 without following symlinks.
///
/// A symlink at `path` is itself replaced, and the directory above `path` must be a real
/// directory. When that directory is missing it is created with mode 0700, but its own parent must
/// exist.
pub fn write_private_replacing_links(path: &Path, contents: &[u8]) -> Result<()> {
    let dir = parent(path);
    match std::fs::symlink_metadata(dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(Error::io("write into", dir)(
                ErrorKind::NotADirectory.into(),
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => create_private_dir(dir)?,
        Err(e) => return Err(Error::io("inspect", dir)(e)),
    }
    TempFile::create(dir)?.write_and_replace(contents, Permissions::PRIVATE, path)
}

/// Follows symlinks from `path` to the file to write. The result may not exist yet.
pub(crate) fn resolve_target(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..=MAX_SYMLINK_HOPS {
        let metadata = match std::fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(current),
            Err(e) => return Err(Error::io("inspect", &current)(e)),
        };
        if metadata.is_file() {
            return Ok(current);
        }
        if !metadata.file_type().is_symlink() {
            return Err(Error::NotAFile { path: current });
        }
        let link = std::fs::read_link(&current).map_err(Error::io("read link", &current))?;
        current = parent(&current).join(link);
    }
    Err(Error::SymlinkLoop {
        path: path.to_path_buf(),
    })
}

/// A temporary file that is deleted when dropped unless it has replaced its target.
struct TempFile {
    path: PathBuf,
    file: File,
    replaced: bool,
}

impl TempFile {
    /// Creates `.kumo-<16 hex>.tmp` in `dir` with mode 0600.
    fn create(dir: &Path) -> Result<Self> {
        let random = getrandom::u64().map_err(Error::Random)?;
        let path = dir.join(format!("{TEMP_PREFIX}{random:016x}{TEMP_SUFFIX}"));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(Error::io("create", &path))?;
        Ok(Self {
            path,
            file,
            replaced: false,
        })
    }

    /// Writes `contents`, sets the final mode and renames the file to `target`.
    fn write_and_replace(
        mut self,
        contents: &[u8],
        permissions: Permissions,
        target: &Path,
    ) -> Result<()> {
        self.file
            .write_all(contents)
            .map_err(Error::io("write", &self.path))?;
        self.file
            .set_permissions(permissions.to_std())
            .map_err(Error::io("set permissions on", &self.path))?;
        self.file
            .sync_all()
            .map_err(Error::io("sync", &self.path))?;
        std::fs::rename(&self.path, target).map_err(Error::io("replace", target))?;
        self.replaced = true;
        sync_dir(parent(target))
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.replaced {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::fs::file_mode;

    fn perms(mode: u16) -> Permissions {
        Permissions::new(mode).unwrap()
    }

    fn names(dir: &Path) -> Vec<OsString> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    fn read(path: &Path) -> Vec<u8> {
        std::fs::read(path).unwrap()
    }

    fn is_symlink(path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .unwrap()
            .file_type()
            .is_symlink()
    }

    #[test]
    fn temp_file_is_private_and_removed_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let temp = TempFile::create(dir.path()).unwrap();
        let name = temp.path.file_name().unwrap().to_str().unwrap();
        let hex = name
            .strip_prefix(".kumo-")
            .and_then(|rest| rest.strip_suffix(".tmp"));
        assert!(
            hex.is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit())),
            "{name}"
        );
        assert_eq!(file_mode(&temp.path), 0o600);
        drop(temp);
        assert_eq!(names(dir.path()), Vec::<OsString>::new());
    }

    #[test]
    fn writes_the_requested_mode() {
        let dir = tempfile::tempdir().unwrap();
        for m in [0o600, 0o644, 0o755, 0o400, 0o777, 0o000] {
            let file = dir.path().join(format!("f{m:o}"));
            write(&file, b"data", perms(m)).unwrap();
            assert_eq!(file_mode(&file), m, "{m:o}");
            if m & 0o400 != 0 {
                assert_eq!(read(&file), b"data");
            }
        }
    }

    #[test]
    fn replaces_contents_and_mode_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        write(&file, b"old", perms(0o644)).unwrap();
        write(&file, b"new", perms(0o600)).unwrap();
        assert_eq!(read(&file), b"new");
        assert_eq!(file_mode(&file), 0o600);
        assert_eq!(names(dir.path()), ["file"]);
    }

    #[test]
    fn failed_rename_removes_the_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let busy = dir.path().join("busy");
        std::fs::create_dir(&busy).unwrap();
        std::fs::write(busy.join("inside"), b"").unwrap();
        let temp = TempFile::create(dir.path()).unwrap();
        assert!(matches!(
            temp.write_and_replace(b"x", perms(0o600), &busy),
            Err(Error::Io {
                action: "replace",
                ..
            })
        ));
        assert_eq!(names(dir.path()), ["busy"]);
    }

    #[test]
    fn write_private_following_links_never_creates_dirs() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            write_private_following_links(&dir.path().join("missing/file"), b"x"),
            Err(Error::Io {
                action: "find directory",
                ..
            })
        ));
        assert!(!dir.path().join("missing").exists());
        let file = dir.path().join("file");
        write_private_following_links(&file, b"x").unwrap();
        assert_eq!(file_mode(&file), 0o600);
    }

    #[test]
    fn write_private_replacing_links_replaces_a_symlink_instead_of_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("outside"), b"old").unwrap();
        symlink("outside", root.join("link")).unwrap();
        write_private_replacing_links(&root.join("link"), b"new").unwrap();
        assert!(!is_symlink(&root.join("link")));
        assert_eq!(read(&root.join("link")), b"new");
        assert_eq!(file_mode(&root.join("link")), 0o600);
        assert_eq!(read(&root.join("outside")), b"old");
    }

    #[test]
    fn write_private_replacing_links_needs_a_real_directory() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("real")).unwrap();
        symlink("real", root.join("linked")).unwrap();
        std::fs::write(root.join("file"), b"").unwrap();
        for (bad, expected) in [
            ("linked/f", "write into"),
            ("file/f", "write into"),
            ("missing/deeper/f", "create directory"),
        ] {
            assert!(
                matches!(
                    write_private_replacing_links(&root.join(bad), b"x"),
                    Err(Error::Io { action, .. }) if action == expected
                ),
                "{bad}"
            );
        }
        assert_eq!(names(&root.join("real")), Vec::<OsString>::new());

        write_private_replacing_links(&root.join("new/f"), b"x").unwrap();
        assert_eq!(file_mode(&root.join("new")), 0o700);
        assert_eq!(read(&root.join("new/f")), b"x");
    }

    #[test]
    fn creates_missing_parents_private() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a/b/file");
        write(&file, b"x", perms(0o644)).unwrap();
        assert_eq!(file_mode(&dir.path().join("a")), 0o700);
        assert_eq!(file_mode(&dir.path().join("a/b")), 0o700);
        assert_eq!(file_mode(&file), 0o644);
    }

    #[test]
    fn writes_through_symlinks_and_keeps_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        for target in ["real", "sub/real"] {
            std::fs::write(root.join(target), b"old").unwrap();
        }
        let links = [
            ("absolute", root.join("real")),
            ("relative", PathBuf::from("real")),
            ("into_sub", PathBuf::from("sub/real")),
            ("sub/up", PathBuf::from("../real")),
        ];
        for (link, target) in &links {
            symlink(target, root.join(link)).unwrap();
        }
        for (link, target) in links {
            let link = root.join(link);
            write(&link, b"new", perms(0o600)).unwrap();
            assert!(is_symlink(&link));
            assert_eq!(std::fs::read_link(&link).unwrap(), target);
            assert_eq!(read(&link), b"new");
            std::fs::write(&link, b"old").unwrap();
        }
        assert_eq!(
            names(root),
            ["absolute", "into_sub", "real", "relative", "sub"]
        );
        assert_eq!(names(&root.join("sub")), ["real", "up"]);
    }

    #[test]
    fn follows_a_chain_of_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("real"), b"old").unwrap();
        symlink("real", root.join("l2")).unwrap();
        symlink("l2", root.join("l1")).unwrap();
        write(&root.join("l1"), b"new", perms(0o640)).unwrap();
        assert!(is_symlink(&root.join("l1")) && is_symlink(&root.join("l2")));
        assert_eq!(read(&root.join("real")), b"new");
        assert_eq!(file_mode(&root.join("real")), 0o640);
    }

    #[test]
    fn creates_the_target_of_a_broken_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        symlink("missing", root.join("link")).unwrap();
        symlink("x/y/file", root.join("deep")).unwrap();
        symlink("link", root.join("chain")).unwrap();

        write(&root.join("chain"), b"a", perms(0o600)).unwrap();
        assert!(is_symlink(&root.join("chain")) && is_symlink(&root.join("link")));
        assert_eq!(read(&root.join("missing")), b"a");

        write(&root.join("deep"), b"b", perms(0o600)).unwrap();
        assert_eq!(read(&root.join("x/y/file")), b"b");
        assert_eq!(file_mode(&root.join("x")), 0o700);
        assert_eq!(file_mode(&root.join("x/y")), 0o700);
    }

    /// Builds `l0 -> l1 -> ... -> real` with `links` links in `root` and returns the path of `l0`.
    fn symlink_chain(root: &Path, links: usize) -> PathBuf {
        std::fs::write(root.join("real"), b"old").unwrap();
        let mut target = PathBuf::from("real");
        for i in (0..links).rev() {
            let link = PathBuf::from(format!("l{i}"));
            symlink(&target, root.join(&link)).unwrap();
            target = link;
        }
        root.join(target)
    }

    #[test]
    fn follows_max_symlink_hops_but_no_more() {
        let ok = tempfile::tempdir().unwrap();
        write(
            &symlink_chain(ok.path(), MAX_SYMLINK_HOPS),
            b"new",
            perms(0o600),
        )
        .unwrap();
        assert_eq!(read(&ok.path().join("real")), b"new");

        let too_long = tempfile::tempdir().unwrap();
        let start = symlink_chain(too_long.path(), MAX_SYMLINK_HOPS + 1);
        assert!(matches!(
            write(&start, b"new", perms(0o600)),
            Err(Error::SymlinkLoop { path }) if path == start
        ));
        assert_eq!(read(&too_long.path().join("real")), b"old");
    }

    #[test]
    fn rejects_symlink_loops_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        symlink("b", root.join("a")).unwrap();
        symlink("a", root.join("b")).unwrap();
        symlink("self", root.join("self")).unwrap();
        std::fs::create_dir(root.join("dir")).unwrap();
        symlink("dir", root.join("to_dir")).unwrap();

        for looped in ["a", "self"] {
            assert!(matches!(
                write(&root.join(looped), b"x", perms(0o600)),
                Err(Error::SymlinkLoop { .. })
            ));
        }
        for not_file in ["dir", "to_dir"] {
            assert!(matches!(
                write(&root.join(not_file), b"x", perms(0o600)),
                Err(Error::NotAFile { .. })
            ));
        }
        assert_eq!(names(&root.join("dir")), Vec::<OsString>::new());
        assert_eq!(names(root), ["a", "b", "dir", "self", "to_dir"]);
    }
}

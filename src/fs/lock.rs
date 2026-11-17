//! The lock that keeps a second kumo off the same data repository.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crate::fs::{create_private_dir, parent};
use crate::{Error, Result};

/// Holds the lock until dropped. The lock file itself is never deleted.
#[derive(Debug)]
#[must_use = "the lock is released as soon as this value is dropped"]
pub struct Lock {
    _file: File,
}

impl Lock {
    /// Locks `path`, creating it with mode 0600. Its directory is created with mode 0700 when only
    /// that last directory is missing. Fails with [`Error::Locked`] while any other `Lock` on the
    /// same file exists, in this process or another.
    pub fn acquire(path: &Path) -> Result<Self> {
        create_private_dir(parent(path))?;
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(Error::io("open", path))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(Error::Locked {
                path: path.to_path_buf(),
            }),
            Err(TryLockError::Error(e)) => Err(Error::io("lock", path)(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::file_mode;

    #[test]
    fn second_lock_fails_until_the_first_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let first = Lock::acquire(&path).unwrap();
        assert!(matches!(Lock::acquire(&path), Err(Error::Locked { .. })));
        drop(first);
        assert!(path.exists());
        let _again = Lock::acquire(&path).unwrap();
    }

    #[test]
    fn creates_a_private_file_and_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let path = dir.path().join(".git/kumo/lock");
        let _lock = Lock::acquire(&path).unwrap();
        assert_eq!(file_mode(&path), 0o600);
        assert_eq!(file_mode(&dir.path().join(".git/kumo")), 0o700);
    }

    #[test]
    fn does_not_create_more_than_the_last_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".git/kumo/lock");
        assert!(matches!(
            Lock::acquire(&path),
            Err(Error::Io {
                action: "create directory",
                ..
            })
        ));
        assert!(!dir.path().join(".git").exists());
    }
}

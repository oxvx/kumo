//! `~/.kumo`, the folder that holds everything kumo keeps on this machine.

use crate::env::Paths;
use crate::fs::{self, atomic, create_private_dir, create_private_dir_no_follow};
use crate::{Error, Result};

/// The names in the folder besides the data repository.
const NAMES: [&str; 6] = [
    ".gitignore",
    ".DS_Store",
    "backups",
    "config.toml",
    "lock",
    "tmp",
];

/// Keeps the folder out of a git repository of the home directory.
const GITIGNORE: &str = "*\n";

/// The clone of a first run in the folder of temporary files is named `<CLONE_PREFIX><16 hex>`.
pub(crate) const CLONE_PREFIX: &str = "init-";

/// Whether this machine is set up: something is at [`Paths::repo`]. [`Error::LocalNotADataRepo`]
/// when nothing is there and `~/.kumo` is not a folder or holds a name kumo does not use.
/// Writes nothing.
pub fn is_set_up(paths: &Paths) -> Result<bool> {
    if !fs::exists_no_follow(&paths.root)? {
        return Ok(false);
    }
    if !paths.root.is_dir() {
        return Err(Error::LocalNotADataRepo);
    }
    if fs::exists_no_follow(&paths.repo)? {
        return Ok(true);
    }
    let unreadable = || Error::io("read directory", &paths.root);
    for entry in std::fs::read_dir(&paths.root).map_err(unreadable())? {
        let name = entry.map_err(unreadable())?.file_name();
        if !NAMES.iter().any(|known| name == *known) {
            return Err(Error::LocalNotADataRepo);
        }
    }
    Ok(false)
}

/// Creates what is missing of `~/.kumo`, its folder of temporary files, both with mode 0700, and
/// its `.gitignore`. Creates nothing when [`is_set_up`] is an error. An error when the folder of
/// temporary files is a symlink or a file.
pub(crate) fn create(paths: &Paths) -> Result<()> {
    is_set_up(paths)?;
    create_private_dir(&paths.root)?;
    create_private_dir_no_follow(&paths.tmp)?;
    let gitignore = paths.root.join(".gitignore");
    if fs::exists_no_follow(&gitignore)? {
        return Ok(());
    }
    atomic::write_private_following_links(&gitignore, GITIGNORE.as_bytes(), &paths.tmp)
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::fs::{file_mode, names};

    fn paths(home: &tempfile::TempDir) -> Paths {
        Paths::new(home.path())
    }

    #[test]
    fn only_a_data_repository_makes_the_machine_set_up() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        assert!(!is_set_up(&paths).unwrap());
        assert!(!paths.root.exists());

        std::fs::create_dir(&paths.root).unwrap();
        assert!(!is_set_up(&paths).unwrap());
        for name in NAMES {
            std::fs::write(paths.root.join(name), b"").unwrap();
        }
        assert!(!is_set_up(&paths).unwrap());

        std::fs::create_dir(&paths.repo).unwrap();
        assert!(is_set_up(&paths).unwrap());
        std::fs::write(paths.root.join("notes"), b"").unwrap();
        assert!(is_set_up(&paths).unwrap());
    }

    #[test]
    fn a_broken_link_at_the_data_repository_counts_as_set_up() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        std::fs::create_dir(&paths.root).unwrap();
        symlink("missing", &paths.repo).unwrap();
        assert!(is_set_up(&paths).unwrap());
    }

    #[test]
    fn a_folder_with_other_names_is_refused_and_left_alone() {
        for name in [".git", "kumo.toml", "Config.toml", "notes"] {
            let home = tempfile::tempdir().unwrap();
            let paths = paths(&home);
            std::fs::create_dir(&paths.root).unwrap();
            std::fs::write(paths.root.join(name), b"").unwrap();
            for result in [is_set_up(&paths).map(drop), create(&paths)] {
                assert!(matches!(result, Err(Error::LocalNotADataRepo)), "{name}");
            }
            assert_eq!(names(&paths.root), [name]);
        }
    }

    #[test]
    fn a_file_or_a_broken_link_at_the_folder_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        std::fs::write(&paths.root, b"mine").unwrap();
        assert!(matches!(create(&paths), Err(Error::LocalNotADataRepo)));
        assert_eq!(std::fs::read(&paths.root).unwrap(), b"mine");

        std::fs::remove_file(&paths.root).unwrap();
        symlink("missing", &paths.root).unwrap();
        assert!(matches!(create(&paths), Err(Error::LocalNotADataRepo)));
        assert_eq!(names(home.path()), [".kumo"]);
    }

    #[test]
    fn creates_a_private_folder_that_git_ignores() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        create(&paths).unwrap();
        assert_eq!(file_mode(&paths.root), 0o700);
        assert_eq!(file_mode(&paths.tmp), 0o700);
        let gitignore = paths.root.join(".gitignore");
        assert_eq!(std::fs::read(&gitignore).unwrap(), b"*\n");
        assert_eq!(names(&paths.root), [".gitignore", "tmp"]);

        std::fs::write(&gitignore, b"mine\n").unwrap();
        create(&paths).unwrap();
        assert_eq!(std::fs::read(&gitignore).unwrap(), b"mine\n");
    }

    #[test]
    fn a_link_at_the_folder_of_temporary_files_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        let outside = home.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        create(&paths).unwrap();
        std::fs::remove_dir(&paths.tmp).unwrap();
        symlink(&outside, &paths.tmp).unwrap();
        // With and without the `.gitignore`.
        for _ in 0..2 {
            assert!(
                matches!(create(&paths), Err(Error::Io { action: "create directory", ref source, .. })
                    if source.kind() == ErrorKind::NotADirectory)
            );
            let _ = std::fs::remove_file(paths.root.join(".gitignore"));
        }
        assert_eq!(names(&outside), Vec::<String>::new());
    }
}

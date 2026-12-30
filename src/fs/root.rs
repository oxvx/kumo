//! `~/.kumo`, the folder that holds everything kumo keeps on this machine.

use std::fs::DirEntry;
use std::time::{Duration, SystemTime};

use crate::env::Paths;
use crate::fs::{self, atomic, create_private_dir, create_private_dir_no_follow};
use crate::{Error, Result};

/// The names in the folder besides the data repository.
const NAMES: [&str; 7] = [
    ".gitignore",
    ".DS_Store",
    "backups",
    "config.toml",
    "lock",
    "tmp",
    "update.json",
];

/// Keeps the folder out of a git repository of the home directory.
const GITIGNORE: &str = "*\n";

/// The clone of a first run in the folder of temporary files is named `<CLONE_PREFIX><16 hex>`.
pub(crate) const CLONE_PREFIX: &str = "init-";

/// The files of an update are in a folder named `<UPDATE_PREFIX><16 hex>`.
pub(crate) const UPDATE_PREFIX: &str = "update-";

/// The age at which an item other than a clone is removed. Must be longer than writing one takes.
const LEFTOVER_AGE: Duration = Duration::from_secs(24 * 60 * 60);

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

/// Removes what kumo left in the folder of temporary files when it was ended by force: the clones
/// of first runs, and what else kumo writes there once it is [`LEFTOVER_AGE`] old at `now`. Other
/// names stay, and an item that cannot be removed does too. The caller must have called [`create`]
/// and hold the lock, which every first run holds.
pub(crate) fn clean_tmp(paths: &Paths, now: SystemTime) {
    for entry in std::fs::read_dir(&paths.tmp)
        .into_iter()
        .flatten()
        .flatten()
    {
        remove_leftover(&entry, now);
    }
}

fn remove_leftover(entry: &DirEntry, now: SystemTime) {
    let name = entry.file_name();
    let Some(name) = name.to_str() else { return };
    // The metadata of a symlink is its own, so one is neither a folder nor a file here.
    let Ok(metadata) = entry.metadata() else {
        return;
    };
    let old = metadata
        .modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= LEFTOVER_AGE);
    let clone = has_id(name, CLONE_PREFIX, "");
    let update = has_id(name, UPDATE_PREFIX, "");
    let file = has_id(name, atomic::TEMP_PREFIX, atomic::TEMP_SUFFIX);
    if metadata.is_dir() && (clone || update && old) {
        let _ = std::fs::remove_dir_all(entry.path());
    } else if metadata.is_file() && file && old {
        let _ = std::fs::remove_file(entry.path());
    }
}

/// Whether `name` is `<prefix><16 hex><suffix>`.
fn has_id(name: &str, prefix: &str, suffix: &str) -> bool {
    name.strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix(suffix))
        .is_some_and(|id| id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::io::ErrorKind;
    use std::os::unix::fs::symlink;
    use std::path::Path;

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

    /// Makes `<tmp>/<name>` a folder with a file in it, or a file, last changed `age` before `now`.
    fn leave(paths: &Paths, name: &str, folder: bool, now: SystemTime, age: Duration) {
        let path = paths.tmp.join(name);
        if folder {
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("inside"), b"x").unwrap();
        } else {
            std::fs::write(&path, b"x").unwrap();
        }
        let file = File::open(&path).unwrap();
        file.set_modified(now - age).unwrap();
    }

    #[test]
    fn leftovers_are_removed_by_name_kind_and_age() {
        let home = tempfile::tempdir().unwrap();
        let paths = paths(&home);
        create(&paths).unwrap();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let old = LEFTOVER_AGE;
        let new = old.checked_sub(Duration::from_secs(1)).unwrap();
        let id = "0123456789abcdef";
        let removed = [
            (format!("init-{id}"), true, Duration::ZERO),
            (format!("update-{id}"), true, old),
            (format!(".kumo-{id}.tmp"), false, old),
        ];
        let kept = [
            (format!("init-{id}.txt"), true, old),
            ("init-0123".to_owned(), true, old),
            ("init-0123456789abcdeg".to_owned(), true, old),
            ("init-1123456789abcdef".to_owned(), false, old),
            ("update-1123456789abcdef".to_owned(), true, new),
            ("update-2123456789abcdef".to_owned(), false, old),
            (".kumo-1123456789abcdef.tmp".to_owned(), false, new),
            (".kumo-2123456789abcdef.tmp".to_owned(), true, old),
            (".kumo-0123456789abcdef".to_owned(), false, old),
            ("notes".to_owned(), true, old),
        ];
        for (name, folder, age) in removed.iter().chain(&kept) {
            leave(&paths, name, *folder, now, *age);
        }
        let outside = home.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("f"), b"").unwrap();
        let link = "init-3123456789abcdef";
        symlink(&outside, paths.tmp.join(link)).unwrap();

        clean_tmp(&paths, now);
        let mut expected: Vec<String> = kept.iter().map(|(name, ..)| name.clone()).collect();
        expected.push(link.to_owned());
        expected.sort();
        assert_eq!(names(&paths.tmp), expected);
        assert_eq!(names(&outside), ["f"]);
    }

    #[test]
    fn every_path_outside_the_data_repository_has_a_known_name() {
        let Paths {
            root,
            repo,
            config,
            lock,
            backups,
            update,
            tmp,
            state,
            merge,
        } = Paths::new(Path::new("/h"));
        for path in [config, lock, backups, update, tmp, state, merge] {
            let known = NAMES.iter().any(|name| path == root.join(name));
            assert!(known || path.starts_with(&repo), "{path:?}");
        }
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

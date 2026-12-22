//! Copies of the home files a sync replaces, one folder per sync under `.git/kumo/backups/`, named
//! for the time the sync started in UTC (`YYYYMMDDTHHMMSSZ`, then `-2`, `-3`… when that name is
//! taken), and deleted by a sync that starts more than 30 days later.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::fs::home::HomePath;
use crate::fs::{create_new_private_dir, create_private_dirs_no_follow, create_private_file};
use crate::sync::{BackupReport, SyncFailure};
use crate::{Error, Result};

/// How long a sync keeps the backup folders of earlier syncs.
const KEEP_SECS: u64 = 30 * 24 * 60 * 60;

/// The backups of one sync.
#[derive(Debug)]
pub(crate) struct Backups {
    /// `.git/kumo/backups`.
    dir: PathBuf,
    /// When the sync started, in seconds since the Unix epoch.
    start: u64,
    /// This sync's folder and its copies, once a copy is in it.
    made: Option<BackupReport>,
}

impl Backups {
    /// The backups under `dir` of a sync that started at `start`. `dir` must have a parent.
    pub(crate) fn new(dir: &Path, start: SystemTime) -> Self {
        Self {
            dir: dir.to_path_buf(),
            start: start.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            made: None,
        }
    }

    /// Deletes each folder in `dir` whose name is a backup folder name of a time more than 30 days
    /// before the start. Nothing is deleted when `dir` is not a directory, and other names, files
    /// and symlinks stay. Failures are ignored.
    pub(crate) fn prune(&self) {
        if !std::fs::symlink_metadata(&self.dir).is_ok_and(|meta| meta.is_dir()) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        let oldest_kept = utc_stamp(self.start.saturating_sub(KEEP_SECS));
        for entry in entries.flatten() {
            let name = entry.file_name();
            let expired = name
                .to_str()
                .and_then(stamp_of)
                .is_some_and(|stamp| stamp < oldest_kept.as_str());
            if expired && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Copies `bytes`, the content of the home file `path`, to `<folder>/<path after ~/>`, creating
    /// this sync's folder on the first copy with the first name nothing is at. A symlink at `dir`
    /// or on the way to the copy fails it, and so does anything already at the copy's path. When
    /// the first copy fails, its folder is removed.
    pub(crate) fn save(&mut self, path: &HomePath, bytes: &[u8]) -> Result<()> {
        let backups = self.real_dir()?;
        if let Some(made) = &mut self.made {
            copy_to(&backups.join(&made.folder), path, bytes)?;
            made.count += 1;
        } else {
            let folder = self.first_copy(&backups, path, bytes)?;
            self.made = Some(BackupReport { folder, count: 1 });
        }
        Ok(())
    }

    /// This sync's folder and how many copies are in it; `None` before the first copy.
    pub(crate) fn report(&self) -> Option<BackupReport> {
        self.made.clone()
    }

    /// `error` with the backups made so far.
    pub(crate) fn failure(&self, error: Error) -> Box<SyncFailure> {
        Box::new(SyncFailure {
            error,
            backups: self.report(),
        })
    }

    /// `dir` with every symlink above it resolved, created with mode 0700 when missing. A symlink
    /// or a non-directory at `dir` is an error.
    fn real_dir(&self) -> Result<PathBuf> {
        let parent = self.dir.parent().expect("the backups folder has a parent");
        let name = self.dir.file_name().expect("the backups folder has a name");
        let parent = std::fs::canonicalize(parent).map_err(Error::io("resolve", parent))?;
        create_private_dirs_no_follow(&parent, Path::new(name))
    }

    /// Creates this sync's folder in `backups` and copies the first file to it, as [`copy_to`]
    /// does; returns the folder's name. The folder is removed when the copy fails.
    fn first_copy(&self, backups: &Path, path: &HomePath, bytes: &[u8]) -> Result<String> {
        let name = self.create_folder(backups)?;
        let folder = backups.join(&name);
        copy_to(&folder, path, bytes).inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&folder);
        })?;
        Ok(name)
    }

    /// Creates this sync's folder in `backups`: the start time, or with the first free suffix.
    fn create_folder(&self, backups: &Path) -> Result<String> {
        let stamp = utc_stamp(self.start);
        let mut suffix = 1_u32;
        loop {
            let name = match suffix {
                1 => stamp.clone(),
                n => format!("{stamp}-{n}"),
            };
            if create_new_private_dir(&backups.join(&name))? {
                return Ok(name);
            }
            suffix += 1;
        }
    }
}

/// Copies `bytes` to the path of the home file `path` under `folder`, creating the folders between
/// with mode 0700 and the file with mode 0600.
fn copy_to(folder: &Path, path: &HomePath, bytes: &[u8]) -> Result<()> {
    let below = Path::new(path.relative_to_home());
    let parent = below
        .parent()
        .expect("a home path is relative and not empty");
    let dir = create_private_dirs_no_follow(folder, parent)?;
    let name = below.file_name().expect("a home path names a file");
    create_private_file(&dir.join(name), bytes)
}

/// `secs` since the Unix epoch as `YYYYMMDDTHHMMSSZ` in UTC.
fn utc_stamp(secs: u64) -> String {
    let (days, time) = (secs / 86_400, secs % 86_400);
    // Days to a civil date, from Howard Hinnant's `civil_from_days`, for days from 1970-01-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

/// The time part of a backup folder name, `<stamp>` or `<stamp>-N` with N a `u32` from 2 written
/// as `to_string` writes it, when the stamp is a real UTC date and time.
fn stamp_of(name: &str) -> Option<&str> {
    let stamp = match name.split_once('-') {
        Some((stamp, n)) if n.parse::<u32>().is_ok_and(|v| v >= 2 && v.to_string() == n) => stamp,
        Some(_) => return None,
        None => name,
    };
    let bytes = stamp.as_bytes();
    if !stamp.is_ascii() || bytes.len() != 16 || bytes[8] != b'T' || bytes[15] != b'Z' {
        return None;
    }
    let number = |range: Range<usize>| -> Option<u64> {
        let digits = &stamp[range];
        let all_digits = digits.bytes().all(|b| b.is_ascii_digit());
        all_digits.then_some(digits)?.parse().ok()
    };
    let (year, month, day) = (number(0..4)?, number(4..6)?, number(6..8)?);
    let (hour, minute, second) = (number(9..11)?, number(11..13)?, number(13..15)?);
    let valid = (1..=12).contains(&month)
        && (1..=days_in_month(year, month)).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60;
    valid.then_some(stamp)
}

fn days_in_month(year: u64, month: u64) -> u64 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::fs::file_mode;

    const START: u64 = 1_700_000_000;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn path(p: &str) -> HomePath {
        p.parse().unwrap()
    }

    /// A temporary machine directory and its backups folder, which does not exist yet.
    fn machine_dir() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let backups = root.path().join("backups");
        (root, backups)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn stamps_are_utc_dates_and_times() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(START), "20231114T221320Z");
        assert_eq!(utc_stamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_stamp(4_107_542_399), "21000228T235959Z");
        assert_eq!(utc_stamp(4_107_542_400), "21000301T000000Z");
        assert_eq!(utc_stamp(START - KEEP_SECS), "20231015T221320Z");
    }

    #[test]
    fn only_real_times_with_an_optional_suffix_are_folder_names() {
        for name in [
            "20231114T221320Z",
            "20231114T221320Z-2",
            "20231114T221320Z-10",
            "20000229T235959Z",
        ] {
            assert_eq!(stamp_of(name), Some(&name[..16]), "{name}");
        }
        for name in [
            "notes",
            "20231114T221320",
            "20231114T221320Z-",
            "20231114T221320Z-1",
            "20231114T221320Z-02",
            "20231114T221320Z-x",
            "20231114T221320Z-+2",
            "20231114T221320Z-4294967296",
            "20231314T221320Z",
            "20230230T221320Z",
            "21000229T000000Z",
            "20231114T241320Z",
            "20231114T226020Z",
            "20231114T221360Z",
            "2023111éT22132Z",
            "+0231114T221320Z",
        ] {
            assert_eq!(stamp_of(name), None, "{name}");
        }
    }

    #[test]
    fn copies_go_to_one_private_folder_per_sync() {
        let (_root, dir) = machine_dir();
        let mut backups = Backups::new(&dir, at(START));
        assert_eq!(backups.report(), None);
        backups.save(&path("~/.zshrc"), b"z\n").unwrap();
        backups.save(&path("~/.config/a/b"), b"b\n").unwrap();
        let folder = dir.join("20231114T221320Z");
        assert_eq!(std::fs::read(folder.join(".zshrc")).unwrap(), b"z\n");
        assert_eq!(std::fs::read(folder.join(".config/a/b")).unwrap(), b"b\n");
        for private in [&dir, &folder, &folder.join(".config/a")] {
            assert_eq!(file_mode(private), 0o700, "{private:?}");
        }
        assert_eq!(file_mode(&folder.join(".zshrc")), 0o600);
        assert_eq!(
            backups.report(),
            Some(BackupReport {
                folder: "20231114T221320Z".to_owned(),
                count: 2
            })
        );

        let mut again = Backups::new(&dir, at(START));
        again.save(&path("~/.zshrc"), b"z2\n").unwrap();
        assert_eq!(again.report().unwrap().folder, "20231114T221320Z-2");
        assert_eq!(names(&dir), ["20231114T221320Z", "20231114T221320Z-2"]);
    }

    #[test]
    fn a_failed_later_copy_keeps_the_folder_and_its_count() {
        let (_root, dir) = machine_dir();
        let mut backups = Backups::new(&dir, at(START));
        backups.save(&path("~/.a"), b"a\n").unwrap();
        assert!(
            backups.save(&path("~/.a/b"), b"b\n").is_err(),
            "~/.a is a file"
        );
        assert!(backups.save(&path("~/.a"), b"again\n").is_err(), "taken");
        assert_eq!(backups.report().unwrap().count, 1);
        assert_eq!(
            std::fs::read(dir.join("20231114T221320Z/.a")).unwrap(),
            b"a\n"
        );
    }

    #[test]
    fn a_symlink_at_the_backups_folder_fails_without_being_followed() {
        let (_root, dir) = machine_dir();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), &dir).unwrap();
        let mut backups = Backups::new(&dir, at(START));
        assert!(matches!(
            backups.save(&path("~/.zshrc"), b"z\n"),
            Err(Error::Io { .. })
        ));
        assert_eq!(backups.report(), None);
        assert_eq!(names(outside.path()), Vec::<String>::new());
    }

    #[test]
    fn a_failed_first_copy_removes_the_folder_it_made() {
        let (_root, dir) = machine_dir();
        std::fs::create_dir(&dir).unwrap();
        let mut backups = Backups::new(&dir, at(START));
        let long = format!("~/{}", "n".repeat(300));
        assert!(backups.save(&path(&long), b"x").is_err());
        assert_eq!(backups.report(), None);
        assert_eq!(names(&dir), Vec::<String>::new());
    }

    #[test]
    fn folders_more_than_30_days_old_are_pruned() {
        let (_root, dir) = machine_dir();
        std::fs::create_dir(&dir).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("kept"), b"").unwrap();
        for name in [
            "20231015T221319Z",
            "20231015T221319Z-2",
            "20231015T221319Z-10",
            "20231015T221320Z",
            "20231114T221320Z",
            "notes",
            "20230230T000000Z",
            "20231015T221319Z-1",
        ] {
            std::fs::create_dir(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("f"), b"").unwrap();
        }
        std::fs::write(dir.join("20200101T000000Z-2"), b"a file").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.join("20200101T000000Z")).unwrap();

        Backups::new(&dir, at(START)).prune();
        assert_eq!(
            names(&dir),
            [
                "20200101T000000Z",
                "20200101T000000Z-2",
                "20230230T000000Z",
                "20231015T221319Z-1",
                "20231015T221320Z",
                "20231114T221320Z",
                "notes",
            ]
        );
        assert_eq!(names(outside.path()), ["kept"]);
    }

    #[test]
    fn pruning_a_missing_or_linked_backups_folder_does_nothing() {
        let (_root, dir) = machine_dir();
        Backups::new(&dir, at(START)).prune();
        assert!(!dir.exists());

        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(outside.path().join("20000101T000000Z")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &dir).unwrap();
        Backups::new(&dir, at(START)).prune();
        assert_eq!(names(outside.path()), ["20000101T000000Z"]);
    }
}

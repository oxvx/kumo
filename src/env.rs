//! Process inputs: the home directory, the clock, extra environment for `git` and `curl`, and the
//! path of the running executable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Name of the folder in the home directory that holds everything kumo keeps on this machine.
pub const ROOT_NAME: &str = ".kumo";

/// Where the current time comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clock {
    System,
    Fixed(SystemTime),
}

/// Inputs from the process.
#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    pub clock: Clock,
    /// Variables set on every `git` command in addition to the inherited environment.
    pub git_env: Vec<(OsString, OsString)>,
    /// Variables set on every `curl` command in addition to the inherited environment.
    pub curl_env: Vec<(OsString, OsString)>,
    /// The path of the running kumo executable; `None` when the system cannot tell.
    pub current_exe: Option<PathBuf>,
}

impl Env {
    pub fn now(&self) -> SystemTime {
        match self.clock {
            Clock::System => SystemTime::now(),
            Clock::Fixed(time) => time,
        }
    }

    pub fn paths(&self) -> Paths {
        Paths::new(&self.home)
    }
}

/// The paths of everything kumo keeps on this machine.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Paths {
    /// The folder that holds all the others.
    pub root: PathBuf,
    /// The data repository.
    pub repo: PathBuf,
    pub config: PathBuf,
    pub lock: PathBuf,
    /// The folders that hold the home files each sync replaced.
    pub backups: PathBuf,
    /// What the last check for a new version found, and the version the user skipped.
    pub update: PathBuf,
    /// The folder of temporary files and folders.
    pub tmp: PathBuf,
    /// What this machine last synced, inside the data repository's `.git`.
    pub state: PathBuf,
    /// The commit a merge kumo started is merging, while that merge is in progress. Next to
    /// [`Paths::state`].
    pub merge: PathBuf,
}

impl Paths {
    pub fn new(home: &Path) -> Self {
        let root = home.join(ROOT_NAME);
        let repo = root.join("repo");
        Self::of(root, repo)
    }

    /// The same paths with the data repository at `repo`.
    pub(crate) fn with_repo(&self, repo: &Path) -> Self {
        Self::of(self.root.clone(), repo.to_path_buf())
    }

    fn of(root: PathBuf, repo: PathBuf) -> Self {
        Self {
            config: root.join("config.toml"),
            lock: root.join("lock"),
            backups: root.join("backups"),
            update: root.join("update.json"),
            tmp: root.join("tmp"),
            state: repo.join(".git/kumo/state.json"),
            merge: repo.join(".git/kumo/merge"),
            repo,
            root,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn fixed_clock_returns_its_time() {
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let env = Env {
            home: PathBuf::from("/h"),
            clock: Clock::Fixed(time),
            git_env: Vec::new(),
            curl_env: Vec::new(),
            current_exe: None,
        };
        assert_eq!(env.now(), time);
    }

    #[test]
    fn every_path_is_inside_the_root() {
        let paths = Paths::new(Path::new("/h"));
        assert_eq!(paths.root, Path::new("/h/.kumo"));
        assert_eq!(paths.repo, Path::new("/h/.kumo/repo"));
        assert_eq!(paths.config, Path::new("/h/.kumo/config.toml"));
        assert_eq!(paths.lock, Path::new("/h/.kumo/lock"));
        assert_eq!(paths.backups, Path::new("/h/.kumo/backups"));
        assert_eq!(paths.update, Path::new("/h/.kumo/update.json"));
        assert_eq!(paths.tmp, Path::new("/h/.kumo/tmp"));
        assert_eq!(paths.state, Path::new("/h/.kumo/repo/.git/kumo/state.json"));
        assert_eq!(paths.merge, Path::new("/h/.kumo/repo/.git/kumo/merge"));
    }

    #[test]
    fn another_data_repository_has_its_own_state_and_shares_the_rest() {
        let paths = Paths::new(Path::new("/h"));
        assert_eq!(paths.with_repo(&paths.repo), paths);
        let other = paths.with_repo(Path::new("/t/r"));
        assert_eq!(other.repo, Path::new("/t/r"));
        assert_eq!(other.state, Path::new("/t/r/.git/kumo/state.json"));
        assert_eq!(other.merge, Path::new("/t/r/.git/kumo/merge"));
        assert_eq!(other.config, paths.config);
        assert_eq!(other.tmp, paths.tmp);
    }
}

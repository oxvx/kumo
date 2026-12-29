//! Process inputs: the home directory, the clock, extra environment for `git` and `curl`, and the
//! path of the running executable.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Name of the data repository directory in the home directory.
pub const DATA_REPO_NAME: &str = ".kumo";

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

    /// The file with what the last check for a new version found.
    pub fn update_record(&self) -> PathBuf {
        self.home
            .join("Library/Application Support/kumo/update.json")
    }
}

/// Paths of the data repository and its machine-local files.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Paths {
    /// The data repository.
    pub repo: PathBuf,
    /// Directory of the machine-local files.
    pub machine_dir: PathBuf,
    pub config: PathBuf,
    pub state: PathBuf,
    pub lock: PathBuf,
    /// The commit a merge kumo started is merging, while that merge is in progress.
    pub merge: PathBuf,
    /// The folders that hold the home files each sync replaced.
    pub backups: PathBuf,
    /// The folder of temporary files.
    pub tmp: PathBuf,
}

impl Paths {
    pub fn new(home: &Path) -> Self {
        Self::of_repo(&home.join(DATA_REPO_NAME))
    }

    /// The same layout for a data repository at `repo`.
    pub fn of_repo(repo: &Path) -> Self {
        let machine_dir = repo.join(".git").join("kumo");
        Self {
            config: machine_dir.join("config.toml"),
            state: machine_dir.join("state.json"),
            lock: machine_dir.join("lock"),
            merge: machine_dir.join("merge"),
            backups: machine_dir.join("backups"),
            tmp: machine_dir.join("tmp"),
            repo: repo.to_path_buf(),
            machine_dir,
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
    fn paths_are_inside_the_data_repository() {
        let paths = Paths::new(Path::new("/h"));
        assert_eq!(paths.repo, Path::new("/h/.kumo"));
        assert_eq!(paths.machine_dir, Path::new("/h/.kumo/.git/kumo"));
        assert_eq!(paths.config, Path::new("/h/.kumo/.git/kumo/config.toml"));
        assert_eq!(paths.state, Path::new("/h/.kumo/.git/kumo/state.json"));
        assert_eq!(paths.lock, Path::new("/h/.kumo/.git/kumo/lock"));
        assert_eq!(paths.merge, Path::new("/h/.kumo/.git/kumo/merge"));
        assert_eq!(paths.backups, Path::new("/h/.kumo/.git/kumo/backups"));
        assert_eq!(paths.tmp, Path::new("/h/.kumo/.git/kumo/tmp"));
        assert_eq!(Paths::of_repo(Path::new("/h/.kumo")), paths);
        assert_eq!(
            Paths::of_repo(Path::new("/t/r")).lock,
            Path::new("/t/r/.git/kumo/lock")
        );
    }
}

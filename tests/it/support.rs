//! Machines and remotes for integration tests. Everything lives in temporary directories, and
//! git never reads the developer's configuration.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use kumo::crypto::SecretString;
use kumo::crypto::kdf::KdfParams;
use kumo::env::{Clock, Env};
use kumo::git::{CommitId, Git};
use kumo::sync::Prompts;
use tempfile::TempDir;

/// Scrypt parameters far below the production minimum.
pub fn test_kdf() -> KdfParams {
    KdfParams::new(4, 8, 1).unwrap()
}

/// One expected question and its answer. A `None` reply cancels.
pub enum Answer {
    Passphrase {
        retry: bool,
        reply: Option<&'static str>,
    },
    NewPassphrase(Option<&'static str>),
}

/// Answers questions from a script. Panics on a question that is not the next one in the script,
/// and when dropped with answers left over.
pub struct ScriptedPrompts {
    answers: VecDeque<Answer>,
}

impl ScriptedPrompts {
    pub fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            answers: answers.into_iter().collect(),
        }
    }

    fn next(&mut self, question: &str) -> Answer {
        self.answers
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected question: {question}"))
    }
}

impl Prompts for ScriptedPrompts {
    fn passphrase(&mut self, retry: bool) -> Option<SecretString> {
        match self.next("passphrase") {
            Answer::Passphrase {
                retry: expected,
                reply,
            } => {
                assert_eq!(retry, expected, "retry flag of the passphrase question");
                reply.map(SecretString::from)
            }
            Answer::NewPassphrase(_) => panic!("asked for the passphrase, not a new one"),
        }
    }

    fn new_passphrase(&mut self) -> Option<SecretString> {
        match self.next("new passphrase") {
            Answer::NewPassphrase(reply) => reply.map(SecretString::from),
            Answer::Passphrase { .. } => panic!("asked for a new passphrase, not the passphrase"),
        }
    }
}

impl Drop for ScriptedPrompts {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(
                self.answers.is_empty(),
                "{} scripted answers were not asked for",
                self.answers.len()
            );
        }
    }
}

/// Variables that would point git at another repository; a subset of those `kumo::git` removes.
const REPO_ENV_VARS: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_CONFIG_PARAMETERS",
];

/// Runs git for test setup and inspection. Panics unless it succeeds.
pub fn run_git(cwd: &Path, env: &[(OsString, OsString)], args: &[&str]) -> Vec<u8> {
    let mut cmd = Command::new("git");
    for var in REPO_ENV_VARS {
        cmd.env_remove(var);
    }
    let out = cmd
        .envs(env.iter().map(|(key, value)| (key, value)))
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Git environment for a test HOME. With `identity`, git commits as that author through
/// `user.name` and `user.email`; without it, git refuses to guess an author.
fn git_env(home: &Path, identity: Option<(&str, &str)>) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = vec![
        ("HOME".into(), home.into()),
        ("XDG_CONFIG_HOME".into(), home.join(".config").into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
    ];
    let config: &[(&str, &str)] = match identity {
        Some((name, email)) => &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", name),
            ("GIT_CONFIG_KEY_1", "user.email"),
            ("GIT_CONFIG_VALUE_1", email),
        ],
        None => &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.useConfigOnly"),
            ("GIT_CONFIG_VALUE_0", "true"),
        ],
    };
    for (key, value) in config {
        env.push((key.into(), value.into()));
    }
    env
}

/// A bare repository on branch `main`, standing in for the user's remote.
pub struct Remote {
    _dir: TempDir,
    path: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Remote {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote.git");
        let env = git_env(dir.path(), None);
        run_git(
            dir.path(),
            &env,
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                path.to_str().unwrap(),
            ],
        );
        Self {
            _dir: dir,
            path,
            env,
        }
    }

    pub fn url(&self) -> &str {
        self.path.to_str().unwrap()
    }

    /// The commit `branch` points to.
    pub fn branch_tip(&self, branch: &str) -> CommitId {
        let rev = format!("refs/heads/{branch}");
        let out = run_git(&self.path, &self.env, &["rev-parse", "--verify", &rev]);
        String::from_utf8(out).unwrap().trim_end().parse().unwrap()
    }
}

/// One machine: its own HOME, a fixed clock and an isolated git environment.
pub struct Machine {
    home: TempDir,
    pub env: Env,
}

impl Machine {
    /// A machine whose git author is `name`.
    pub fn new(name: &str) -> Self {
        let email = format!("{}@example.com", name.replace(' ', ".").to_lowercase());
        let home = tempfile::tempdir().unwrap();
        let env = Env {
            home: home.path().to_path_buf(),
            clock: Clock::Fixed(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            git_env: git_env(home.path(), Some((name, &email))),
        };
        Self { home, env }
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The data repository, `~/.kumo`.
    pub fn repo(&self) -> PathBuf {
        self.env.paths().data_repo
    }

    pub fn git(&self) -> Git {
        Git::new(&self.repo(), &self.env.git_env)
    }

    /// The data repository as seen by git with no author configured.
    pub fn git_without_identity(&self) -> Git {
        Git::new(&self.repo(), &git_env(self.home(), None))
    }

    pub fn clone_remote(&self, remote: &Remote) -> Git {
        Git::clone_repo(remote.url(), &self.repo(), &self.env.git_env).unwrap()
    }

    /// Writes a file in the data repository's work tree.
    pub fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.repo().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Runs git in the data repository for setup or inspection.
    pub fn run_git(&self, args: &[&str]) -> String {
        String::from_utf8(run_git(&self.repo(), &self.env.git_env, args)).unwrap()
    }
}

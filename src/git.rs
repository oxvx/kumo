//! Runs git commands on the data repository.
//!
//! Every command removes the variables that would point git at another repository or change how
//! pathspecs match, turns off terminal prompts, runs ssh in batch mode so that a key passphrase or
//! host key question fails instead of waiting, then applies `Env::git_env`. It also turns off
//! commit signing, rerere, hooks, the filesystem monitor, `core.autocrlf` and the global attributes
//! file, checks symlinks out as plain files, and ends connections whose other end is gone.
//!
//! The network commands (clone, fetch and push) run in their own process group with a watchdog,
//! so that [`Running::stop`], or kumo exiting for any reason, ends them and every process they
//! started.

pub(crate) mod parse;

use std::ffi::OsString;
use std::fmt;
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Variables listed by `git rev-parse --local-env-vars`.
const LOCAL_ENV_VARS: [&str; 15] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// Variables that change how every pathspec matches.
const PATHSPEC_ENV_VARS: [&str; 4] = [
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

/// The ssh that git runs. It fails instead of asking on the terminal for a key passphrase or a
/// host key confirmation. `ConnectTimeout` limits the wait for the server's first line, including
/// the time a `ProxyCommand` or a jump host waits for the user to log in or approve. After that
/// line, the `ServerAlive*` options end a connection whose server has not answered for 60 to 75
/// seconds.
const SSH_COMMAND: &str = "ssh -o BatchMode=yes -o ConnectTimeout=300 -o ServerAliveInterval=15 \
                           -o ServerAliveCountMax=4";

/// `-c` options on every command: no commit signing, rerere, hooks, filesystem monitor, global
/// attributes file or line-ending conversion, symlinks checked out as plain files, and objects
/// received by a fetch or a clone checked as `git fsck` does, which refuses trees with duplicate
/// names, unsorted items or items whose mode does not match their object.
/// `core.fsmonitor` is empty rather than `false`: git before 2.36 reads the value as a hook path.
/// `fetch.fsckObjects` is set as well as `transfer.fsckObjects`, which it overrides.
/// An HTTP connection that has been idle for 30 seconds is probed every 5 seconds, and fails when
/// the other machine answers none of the probes; a server that is only slow to reply still answers
/// them. git before 2.50 ignores both settings.
const FIXED_CONFIG: [&str; 22] = [
    "-c",
    "commit.gpgsign=false",
    "-c",
    "rerere.enabled=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.symlinks=false",
    "-c",
    "core.fsmonitor=",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "core.autocrlf=false",
    "-c",
    "transfer.fsckObjects=true",
    "-c",
    "fetch.fsckObjects=true",
    "-c",
    "http.keepAliveIdle=30",
    "-c",
    "http.keepAliveInterval=5",
];

/// The watchdog of a network command: the leader of the command's process group. It ignores
/// SIGTERM and the terminal's stop signals, then writes a line, after which the command may
/// start. Once its standard input, a pipe from kumo, reaches end of file, it sends SIGTERM to the
/// group, which lets git remove its lock files, then SIGCONT, so that a process the terminal
/// stopped, as it stops a background group that reads from it, receives the SIGTERM.
const WATCHDOG_SCRIPT: &str = "trap '' TERM TTIN TTOU; echo; read -r _; kill 0; kill -CONT 0";

/// Largest blob [`Git::read_blobs`] reads, in bytes.
pub const MAX_BLOB_BYTES: u64 = 16 * 1024 * 1024;

/// Files and directories in `.git` that exist while an operation is stopped halfway, and the name
/// of that operation. The first one that exists names the operation.
const OPERATION_MARKERS: [(&str, &str); 6] = [
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("rebase-merge", "rebase"),
    ("rebase-apply/applying", "am"),
    ("rebase-apply", "rebase"),
];

/// The id of a git object: 40 (SHA-1) or 64 (SHA-256) lowercase hex digits.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ObjectId(String);

impl ObjectId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ObjectId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        let hex = s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if matches!(s.len(), 40 | 64) && hex {
            Ok(Self(s.to_owned()))
        } else {
            Err(Error::InvalidObjectId(s.to_owned()))
        }
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The id of a commit object.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CommitId(ObjectId);

impl CommitId {
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl FromStr for CommitId {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self> {
        s.parse().map(Self)
    }
}

impl TryFrom<String> for CommitId {
    type Error = Error;

    fn try_from(s: String) -> Result<Self> {
        s.parse()
    }
}

impl From<CommitId> for String {
    fn from(id: CommitId) -> Self {
        id.0.0
    }
}

impl fmt::Display for CommitId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// What a tree item is, from the type field of `ls-tree`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemKind {
    /// A file or a symlink.
    Blob,
    /// A directory.
    Tree,
    /// A submodule: its object is a commit in another repository.
    Submodule,
}

/// The mode of a tree item, from the mode field of `ls-tree`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemMode {
    /// `100644`: a file that is not executable.
    Regular,
    /// `100755`: an executable file.
    Executable,
    /// `120000`: a symlink.
    Symlink,
    /// `040000`: a directory.
    Tree,
    /// `160000`: a submodule.
    Submodule,
}

impl ItemMode {
    /// What an item of this mode is.
    pub fn kind(self) -> ItemKind {
        match self {
            Self::Regular | Self::Executable | Self::Symlink => ItemKind::Blob,
            Self::Tree => ItemKind::Tree,
            Self::Submodule => ItemKind::Submodule,
        }
    }
}

/// One item directly inside a directory of a commit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TreeItem {
    /// The file name, without the directory.
    pub name: String,
    pub mode: ItemMode,
    pub object: ObjectId,
    /// The size of the blob in bytes. `None` for a directory or a submodule.
    pub size: Option<u64>,
}

/// Result of a merge. Already up to date and fast-forward count as merged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MergeOutcome {
    Merged,
    /// The merge stopped with conflicts and is still in progress.
    Conflicted,
}

/// Commits on each side of `HEAD...<other>`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Divergence {
    /// Commits only in `HEAD`.
    pub ahead: u32,
    /// Commits only in the other commit.
    pub behind: u32,
}

/// Stops the network commands that the [`Git`]s given it run, from any thread. Clones share one
/// state.
#[derive(Clone, Debug, Default)]
pub struct Running(Arc<Mutex<Watched>>);

#[derive(Debug, Default)]
struct Watched {
    stopped: bool,
    next_id: u64,
    /// kumo's end of the standard input of the watchdog of each network command running now.
    pipes: Vec<(u64, ChildStdin)>,
}

impl Running {
    /// Sends SIGTERM to the network commands running now and to every process they started; each
    /// of them that does not succeed fails with [`Error::Quitting`], and so does each later network
    /// command, without starting. Returns at once, without waiting for them to end.
    pub fn stop(&self) {
        let mut watched = self.lock();
        watched.stopped = true;
        watched.pipes.clear();
    }

    /// Whether a network command is running that has not been stopped.
    pub fn is_active(&self) -> bool {
        !self.lock().pipes.is_empty()
    }

    fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn lock(&self) -> MutexGuard<'_, Watched> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a watchdog, then `cmd` in the watchdog's process group.
    fn start(&self, cmd: &mut Command) -> Result<(Child, Watchdog)> {
        let mut watched = self.lock();
        if watched.stopped {
            return Err(Error::Quitting);
        }
        let mut process = Command::new("/bin/sh")
            .args(["-c", WATCHDOG_SCRIPT])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(Error::GitSpawn)?;
        let pipe = process.stdin.take().expect("stdin is piped");
        let mut ready = process.stdout.take().expect("stdout is piped");
        // The watchdog keeps the group until it reads end of file, which needs `pipe` closed.
        let group = i32::try_from(process.id()).expect("process ids fit in an i32");
        let child = ready
            .read_exact(&mut [0])
            .and_then(|()| cmd.process_group(group).spawn());
        let child = match child {
            Ok(child) => child,
            Err(e) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(Error::GitSpawn(e));
            }
        };
        let id = watched.next_id;
        watched.next_id += 1;
        watched.pipes.push((id, pipe));
        let watchdog = Watchdog {
            running: self.clone(),
            id,
            process,
        };
        Ok((child, watchdog))
    }

    /// Removes the pipe of the watchdog `id`. `None` once [`Running::stop`] has closed it.
    fn take_pipe(&self, id: u64) -> Option<ChildStdin> {
        let mut watched = self.lock();
        let index = watched.pipes.iter().position(|(each, _)| *each == id)?;
        Some(watched.pipes.swap_remove(index).1)
    }
}

/// The watchdog of one network command.
struct Watchdog {
    running: Running,
    id: u64,
    process: Child,
}

impl Watchdog {
    /// Ends the watchdog once its command has ended. Unless [`Running::stop`] has already closed
    /// its pipe, the watchdog is killed before the pipe closes, so processes the command left
    /// running, such as a credential cache, are left alone.
    fn finish(mut self) {
        let pipe = self.running.take_pipe(self.id);
        if pipe.is_some() {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
        drop(pipe);
    }
}

/// A git working tree whose `.git` directory is directly inside it.
#[derive(Clone, Debug)]
pub struct Git {
    work_tree: PathBuf,
    /// [`crate::env::Env::git_env`].
    env: Vec<(OsString, OsString)>,
    running: Running,
}

impl Git {
    /// `git_env` is set on every command, as [`crate::env::Env::git_env`] describes. Only kumo
    /// exiting stops its network commands, unless [`Git::with_running`] gives it a [`Running`].
    pub fn new(work_tree: &Path, git_env: &[(OsString, OsString)]) -> Self {
        Self {
            work_tree: work_tree.to_path_buf(),
            env: git_env.to_vec(),
            running: Running::default(),
        }
    }

    /// The same repository, with network commands that `running` stops.
    #[must_use]
    pub fn with_running(mut self, running: &Running) -> Self {
        self.running = running.clone();
        self
    }

    /// Clones `url` into `dest`, naming the remote `origin`. `dest` must be absolute. The index and
    /// the work tree stay empty until [`Git::check_out`]. `running` stops the clone and the network
    /// commands of the returned `Git`.
    pub fn clone_repo(
        url: &str,
        dest: &Path,
        git_env: &[(OsString, OsString)],
        running: &Running,
    ) -> Result<Self> {
        let parent = dest.parent().unwrap_or(dest);
        let mut cmd = base_command(git_env);
        cmd.arg("-C").arg(parent).args([
            "clone",
            "--quiet",
            // A local clone copies objects without the checks of `transfer.fsckObjects`.
            "--no-local",
            "--no-tags",
            "--origin=origin",
            "--no-recurse-submodules",
            "--no-checkout",
            "--",
            url,
        ]);
        let out = network_output(cmd.arg(dest), running)?;
        if !out.status.success() {
            return Err(failure("clone", &out));
        }
        Ok(Self::new(dest, git_env).with_running(running))
    }

    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// `None` on a branch with no commits yet.
    pub fn head(&self) -> Result<Option<CommitId>> {
        self.verify_commit("HEAD")
    }

    /// The current branch, even before its first commit.
    pub fn branch(&self) -> Result<String> {
        let out = self.output(&["symbolic-ref", "-q", "HEAD"])?;
        if !exit_zero_or_one("symbolic-ref", &out)? {
            return Err(Error::DetachedHead);
        }
        std::str::from_utf8(&out.stdout)
            .ok()
            .and_then(|s| s.strip_suffix('\n'))
            .and_then(|s| s.strip_prefix("refs/heads/"))
            .map(str::to_owned)
            .ok_or(Error::GitOutput {
                command: "symbolic-ref",
            })
    }

    /// The URL of the remote `origin` as the repository's config holds it, with any user name or
    /// token hidden by [`parse::redact_remote_url`], then made safe to show by
    /// [`parse::sanitize_stderr`]; `None` without one.
    pub fn remote_url(&self) -> Result<Option<String>> {
        let out = self.output(&["config", "--local", "--get", "remote.origin.url"])?;
        if !exit_zero_or_one("config", &out)? {
            return Ok(None);
        }
        let url = String::from_utf8_lossy(&out.stdout);
        let hidden = parse::redact_remote_url(url.trim_end_matches('\n'));
        Ok(Some(parse::sanitize_stderr(hidden.as_bytes())))
    }

    /// The last fetched commit of `origin/<current branch>`.
    pub fn upstream_head(&self) -> Result<Option<CommitId>> {
        self.verify_commit(&format!("refs/remotes/origin/{}", self.branch()?))
    }

    pub fn fetch(&self) -> Result<()> {
        let out = self.network_output(&["fetch", "--quiet", "--no-tags", "origin"])?;
        if out.status.success() {
            Ok(())
        } else {
            Err(failure("fetch", &out))
        }
    }

    /// Stages additions, changes and deletions of `paths`, even ignored ones.
    pub fn stage(&self, paths: &[&str]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = vec!["add", "-A", "-f", "--"];
        args.extend_from_slice(paths);
        self.run("add", &args).map(drop)
    }

    /// Unstages everything and makes `paths` match `HEAD`. Untracked and ignored files under
    /// `paths` and the pathspecs `extra_clean` are deleted; the rest of the work tree is left as it
    /// is.
    pub fn restore_to_head(&self, paths: &[&str], extra_clean: &[&str]) -> Result<()> {
        self.run("reset", &["reset", "-q"])?;
        if !(paths.is_empty() && extra_clean.is_empty()) {
            let mut clean = vec!["clean", "-f", "-f", "-d", "-x", "-q", "--"];
            clean.extend_from_slice(paths);
            clean.extend_from_slice(extra_clean);
            self.run("clean", &clean)?;
        }
        let mut tracked = Vec::new();
        for &path in paths {
            if !self
                .run("ls-files", &["ls-files", "-z", "--", path])?
                .is_empty()
            {
                tracked.push(path);
            }
        }
        if tracked.is_empty() {
            return Ok(());
        }
        let mut checkout = vec!["checkout", "-q", "HEAD", "--"];
        checkout.extend(tracked);
        self.run("checkout", &checkout).map(drop)
    }

    /// Whether any remote-tracking branch of `origin` exists.
    pub fn has_remote_branches(&self) -> Result<bool> {
        let args = [
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "refs/remotes/origin/",
        ];
        Ok(!self.run("for-each-ref", &args)?.is_empty())
    }

    /// Commits what is staged. `None` when nothing is staged.
    pub fn commit(&self, message: &str) -> Result<Option<CommitId>> {
        let staged = self.output(&["diff", "--cached", "--quiet"])?;
        let nothing_staged = exit_zero_or_one("diff", &staged)?;
        if nothing_staged {
            return Ok(None);
        }
        self.commit_with(&[], message).map(Some)
    }

    /// Commits the merge in progress with `message`, even when its tree is the same as `HEAD`'s.
    pub fn commit_merge(&self, message: &str) -> Result<CommitId> {
        self.commit_with(&["--allow-empty"], message)
    }

    fn commit_with(&self, options: &[&str], message: &str) -> Result<CommitId> {
        let mut args = vec!["commit", "--quiet", "--no-verify", "--cleanup=whitespace"];
        args.extend_from_slice(options);
        args.extend(["-m", message]);
        let out = self.output(&args)?;
        if !out.status.success() {
            if !self.has_identity()? {
                return Err(Error::GitIdentityMissing);
            }
            return Err(failure("commit", &out));
        }
        self.head()?.ok_or(Error::GitOutput { command: "commit" })
    }

    /// Merges `commit` into the current branch, committing with `message` unless it fast-forwards.
    /// Renames are not detected. [`Error::OperationInProgress`] when an operation is already in
    /// progress, or when afterwards a merge of another commit is; nothing is run in the first case.
    /// A merge of `commit` that cannot be committed for lack of a committer identity is aborted.
    pub fn merge(&self, commit: &CommitId, message: &str) -> Result<MergeOutcome> {
        self.refuse_operation_in_progress()?;
        let args = [
            "merge",
            "--quiet",
            "--no-edit",
            "--ff",
            "--no-squash",
            "--no-log",
            "--no-autostash",
            "--no-verify",
            "--no-verify-signatures",
            "-X",
            "no-renames",
            "-m",
            message,
            commit.as_str(),
        ];
        let out = self.output(&args)?;
        if out.status.success() {
            return Ok(MergeOutcome::Merged);
        }
        let in_progress = match self.merge_head()? {
            Some(merging) if merging == *commit => true,
            Some(_) => return Err(Error::OperationInProgress("merge")),
            None => false,
        };
        if !self.has_identity()? {
            if in_progress {
                self.merge_abort()?;
            }
            return Err(Error::GitIdentityMissing);
        }
        if in_progress {
            Ok(MergeOutcome::Conflicted)
        } else {
            Err(failure("merge", &out))
        }
    }

    /// Starts merging `commit` into the current branch without committing, even when it could
    /// fast-forward. Renames are not detected. [`MergeOutcome::Merged`] when every path merged;
    /// the merge is left in progress either way. [`Error::OperationInProgress`] when an operation
    /// is already in progress, or when afterwards a merge of another commit is; nothing is run in
    /// the first case. [`Error::GitIdentityMissing`] when git has no committer identity; no merge
    /// starts then.
    pub fn merge_no_commit(&self, commit: &CommitId) -> Result<MergeOutcome> {
        self.refuse_operation_in_progress()?;
        let args = [
            "merge",
            "--quiet",
            "--no-commit",
            "--no-ff",
            "--no-squash",
            "--no-log",
            "--no-autostash",
            "--no-verify",
            "--no-verify-signatures",
            "-X",
            "no-renames",
            commit.as_str(),
        ];
        let out = self.output(&args)?;
        match self.merge_head()? {
            Some(merging) if merging == *commit => {}
            Some(_) => return Err(Error::OperationInProgress("merge")),
            None => {
                return Err(if out.status.success() {
                    Error::GitOutput { command: "merge" }
                } else if !self.has_identity()? {
                    Error::GitIdentityMissing
                } else {
                    failure("merge", &out)
                });
            }
        }
        Ok(if out.status.success() {
            MergeOutcome::Merged
        } else {
            MergeOutcome::Conflicted
        })
    }

    /// The commit being merged. `None` when no merge is in progress.
    pub fn merge_head(&self) -> Result<Option<CommitId>> {
        self.verify_commit("MERGE_HEAD")
    }

    /// Makes `paths` in the index and the work tree what they are in `commit`, resolving their
    /// conflicts.
    pub fn checkout_paths(&self, commit: &CommitId, paths: &[&str]) -> Result<()> {
        let mut args = vec!["checkout", "-q", commit.as_str(), "--"];
        args.extend_from_slice(paths);
        self.run("checkout", &args).map(drop)
    }

    /// Removes `paths` from the index and the work tree, resolving their conflicts. Paths that do
    /// not exist are skipped.
    pub fn remove_paths(&self, paths: &[&str]) -> Result<()> {
        let mut args = vec!["rm", "-q", "-f", "--ignore-unmatch", "--"];
        args.extend_from_slice(paths);
        self.run("rm", &args).map(drop)
    }

    /// Whether the index has paths with unresolved conflicts.
    pub fn has_unmerged_paths(&self) -> Result<bool> {
        Ok(!self.run("ls-files", &["ls-files", "-u", "-z"])?.is_empty())
    }

    pub fn merge_abort(&self) -> Result<()> {
        self.run("merge --abort", &["merge", "--abort"]).map(drop)
    }

    /// The operation stopped halfway in the repository: `merge`, `cherry-pick`, `revert`, `am` or
    /// `rebase`. Only looks for the files git leaves in `.git` meanwhile.
    pub fn operation_in_progress(&self) -> Result<Option<&'static str>> {
        let git_dir = self.work_tree.join(".git");
        for (marker, operation) in OPERATION_MARKERS {
            let path = git_dir.join(marker);
            match std::fs::symlink_metadata(&path) {
                Ok(_) => return Ok(Some(operation)),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io("inspect", &path)(e)),
            }
        }
        Ok(None)
    }

    /// [`Error::OperationInProgress`] when [`Git::operation_in_progress`] finds one.
    pub fn refuse_operation_in_progress(&self) -> Result<()> {
        match self.operation_in_progress()? {
            Some(operation) => Err(Error::OperationInProgress(operation)),
            None => Ok(()),
        }
    }

    /// The best common ancestor of `a` and `b`. `None` when they share no history.
    pub fn merge_base(&self, a: &CommitId, b: &CommitId) -> Result<Option<CommitId>> {
        let out = self.output(&["merge-base", a.as_str(), b.as_str()])?;
        if !exit_zero_or_one("merge-base", &out)? {
            return Ok(None);
        }
        parse::commit_id_line(&out.stdout)
            .map(Some)
            .ok_or(Error::GitOutput {
                command: "merge-base",
            })
    }

    /// Whether `ancestor` is `descendant` or one of its ancestors.
    pub fn is_ancestor(&self, ancestor: &CommitId, descendant: &CommitId) -> Result<bool> {
        let args = [
            "merge-base",
            "--is-ancestor",
            ancestor.as_str(),
            descendant.as_str(),
        ];
        exit_zero_or_one("merge-base", &self.output(&args)?)
    }

    /// Moves the current branch to `commit`, keeping changes in the work tree that `commit` does
    /// not touch. Fails without changing anything when a changed file would be overwritten.
    pub fn reset_keep(&self, commit: &CommitId) -> Result<()> {
        self.run("reset", &["reset", "-q", "--keep", commit.as_str()])
            .map(drop)
    }

    /// Moves the current branch to `commit` and fills the index and the work tree with it,
    /// replacing what they hold.
    pub fn check_out(&self, commit: &CommitId) -> Result<()> {
        self.run("reset", &["reset", "--hard", "-q", commit.as_str()])
            .map(drop)
    }

    /// Pushes the current branch to `origin` and sets `origin/<branch>` as its tracking branch.
    /// [`Error::PushRejected`] when `origin` has commits that are not here, and
    /// [`Error::PushRefused`] when `origin` reports `[remote rejected]`, as a hook or a branch
    /// protection does.
    pub fn push(&self) -> Result<()> {
        let args = ["push", "--porcelain", "--no-signed", "-u", "origin", "HEAD"];
        let out = self.network_output(&args)?;
        if out.status.success() {
            Ok(())
        } else if parse::push_rejected(&out.stdout) {
            Err(Error::PushRejected)
        } else if let Some(reason) = parse::push_refusal(&out.stdout) {
            Err(Error::PushRefused {
                reason,
                stderr: parse::push_stderr(&out.stderr),
            })
        } else {
            Err(failure("push", &out))
        }
    }

    /// The items directly inside directory `dir` of `commit`. Empty when `dir` is not a directory
    /// there.
    pub fn list_dir(&self, commit: &CommitId, dir: &str) -> Result<Vec<TreeItem>> {
        let pathspec = format!("{dir}/");
        self.ls_tree(commit, Some(&pathspec), &pathspec)
    }

    /// The items at the top of the tree of `commit`.
    pub fn list_top(&self, commit: &CommitId) -> Result<Vec<TreeItem>> {
        self.ls_tree(commit, None, "")
    }

    /// `ls-tree -l -z --full-tree <commit> [-- <path>]`, read as [`parse::tree_items`] does with
    /// `dir_prefix`.
    fn ls_tree(
        &self,
        commit: &CommitId,
        path: Option<&str>,
        dir_prefix: &str,
    ) -> Result<Vec<TreeItem>> {
        let mut args = vec!["ls-tree", "-l", "-z", "--full-tree", commit.as_str()];
        if let Some(path) = path {
            args.extend(["--", path]);
        }
        parse::tree_items(&self.run("ls-tree", &args)?, dir_prefix)
            .ok_or(Error::GitOutput { command: "ls-tree" })
    }

    /// The contents of the blobs `ids`, in the same order. [`Error::BlobTooLarge`] when one is
    /// larger than [`MAX_BLOB_BYTES`]; nothing is read then.
    pub fn read_blobs(&self, ids: &[ObjectId]) -> Result<Vec<Vec<u8>>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = String::new();
        for id in ids {
            input.push_str(id.as_str());
            input.push('\n');
        }
        let bad_output = || Error::GitOutput {
            command: "cat-file",
        };
        let check = self.run_with_input("cat-file", &["cat-file", "--batch-check"], &input)?;
        let sizes = parse::batch_check(&check, ids).ok_or_else(bad_output)?;
        if sizes.iter().any(|&size| size > MAX_BLOB_BYTES) {
            return Err(Error::BlobTooLarge {
                limit: MAX_BLOB_BYTES,
            });
        }
        let out = self.run_with_input("cat-file", &["cat-file", "--batch"], &input)?;
        parse::batch(&out, ids).ok_or_else(bad_output)
    }

    /// The size in bytes of the tree object each of `revs` names, in the same order; `None` for a
    /// rev that names nothing or an object that is not a tree. Each rev must be one line without
    /// spaces, such as `<commit>:<path>`.
    pub fn tree_sizes(&self, revs: &[String]) -> Result<Vec<Option<u64>>> {
        if revs.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = revs.join("\n");
        input.push('\n');
        let out = self.run_with_input("cat-file", &["cat-file", "--batch-check"], &input)?;
        parse::tree_sizes(&out, revs).ok_or(Error::GitOutput {
            command: "cat-file",
        })
    }

    /// How far `HEAD` and `other` have moved apart.
    pub fn divergence(&self, other: &CommitId) -> Result<Divergence> {
        let range = format!("HEAD...{other}");
        let args = ["rev-list", "--left-right", "--count", range.as_str()];
        parse::left_right_counts(&self.run("rev-list", &args)?).ok_or(Error::GitOutput {
            command: "rev-list",
        })
    }

    /// Whether a commit reachable from `HEAD` changes `path`, a path in the repository without
    /// pathspec magic, following every parent of a merge.
    pub fn path_in_history(&self, path: &str) -> Result<bool> {
        let args = ["rev-list", "-n", "1", "--full-history", "HEAD", "--", path];
        Ok(!self.run("rev-list", &args)?.is_empty())
    }

    /// `None` when `rev` does not name a commit.
    fn verify_commit(&self, rev: &str) -> Result<Option<CommitId>> {
        let out = self.output(&["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")])?;
        if !exit_zero_or_one("rev-parse", &out)? {
            return Ok(None);
        }
        parse::commit_id_line(&out.stdout)
            .map(Some)
            .ok_or(Error::GitOutput {
                command: "rev-parse",
            })
    }

    /// Whether git has a committer name and email to commit with.
    fn has_identity(&self) -> Result<bool> {
        Ok(self
            .output(&["var", "GIT_COMMITTER_IDENT"])?
            .status
            .success())
    }

    fn run(&self, command: &'static str, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.output(args)?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(failure(command, &out))
        }
    }

    fn output(&self, args: &[&str]) -> Result<Output> {
        output(&mut self.command(args))
    }

    /// [`Git::output`] for a network command.
    fn network_output(&self, args: &[&str]) -> Result<Output> {
        network_output(&mut self.command(args), &self.running)
    }

    /// [`Git::run`] with `input` on standard input.
    fn run_with_input(&self, command: &'static str, args: &[&str], input: &str) -> Result<Vec<u8>> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(Error::GitSpawn)?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        // Written from another thread: git may fill the output pipe before it reads all input.
        // A write error means git exited early, which its exit status reports.
        let out = std::thread::scope(|scope| {
            scope.spawn(move || stdin.write_all(input.as_bytes()));
            child.wait_with_output()
        })
        .map_err(Error::GitSpawn)?;
        let out = tools_checked(out)?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(failure(command, &out))
        }
    }

    /// A command on exactly this repository; git does not search parent directories for one.
    fn command(&self, args: &[&str]) -> Command {
        let mut cmd = base_command(&self.env);
        cmd.arg("-C")
            .arg(&self.work_tree)
            .arg("--git-dir")
            .arg(self.work_tree.join(".git"))
            .arg("--work-tree")
            .arg(&self.work_tree)
            .args(args);
        cmd
    }
}

/// A git command with the fixed environment and configuration, before its arguments. git's
/// messages stay in English: kumo matches them as text.
fn base_command(git_env: &[(OsString, OsString)]) -> Command {
    let mut cmd = Command::new("git");
    for var in LOCAL_ENV_VARS.iter().chain(&PATHSPEC_ENV_VARS) {
        cmd.env_remove(var);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_SSH_COMMAND", SSH_COMMAND)
        .env("LC_ALL", "C")
        .envs(git_env.iter().map(|(key, value)| (key, value)))
        .args(FIXED_CONFIG)
        .stdin(Stdio::null());
    cmd
}

/// Runs `cmd` and collects its output; [`Error::DeveloperToolsMissing`] when it failed for lack of
/// the Command Line Tools.
fn output(cmd: &mut Command) -> Result<Output> {
    tools_checked(cmd.output().map_err(Error::GitSpawn)?)
}

/// Runs `cmd` under a watchdog that `running` controls and collects its output.
/// [`Error::Quitting`] when `cmd` did not succeed and `running` has been stopped, and
/// [`Error::DeveloperToolsMissing`] as [`output`] gives it.
fn network_output(cmd: &mut Command, running: &Running) -> Result<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, watchdog) = running.start(cmd)?;
    let out = child.wait_with_output();
    watchdog.finish();
    let out = out.map_err(Error::GitSpawn)?;
    if !out.status.success() && running.is_stopped() {
        return Err(Error::Quitting);
    }
    tools_checked(out)
}

/// `out`, or [`Error::DeveloperToolsMissing`] when the command failed with the message that the
/// Command Line Tools are not installed.
fn tools_checked(out: Output) -> Result<Output> {
    if !out.status.success() && parse::developer_tools_missing(&out.stderr) {
        return Err(Error::DeveloperToolsMissing);
    }
    Ok(out)
}

/// `true` for exit 0, `false` for exit 1, an error for any other exit.
fn exit_zero_or_one(command: &'static str, out: &Output) -> Result<bool> {
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failure(command, out)),
    }
}

fn failure(command: &'static str, out: &Output) -> Error {
    Error::Git {
        command,
        code: out.status.code(),
        stderr: parse::sanitize_stderr(&out.stderr),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn commit_id_rules() {
        let sha1 = "0123456789abcdef0123456789abcdef01234567";
        let sha256 = "a".repeat(64);
        for ok in [sha1, sha256.as_str()] {
            assert_eq!(ok.parse::<CommitId>().unwrap().as_str(), ok);
        }
        for bad in [
            &sha1[..39],
            &format!("{sha1}0"),
            &sha256[..63],
            &sha1.to_uppercase(),
            &format!("{}g", &sha1[..39]),
            "",
        ] {
            assert!(
                matches!(bad.parse::<CommitId>(), Err(Error::InvalidObjectId(_))),
                "{bad}"
            );
        }
        let id: CommitId = sha1.parse().unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(serde_json::from_str::<CommitId>(&json).unwrap(), id);
    }

    fn args(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    /// The environment changes of `cmd`; `None` means the variable is removed.
    fn envs(cmd: &Command) -> Vec<(String, Option<String>)> {
        cmd.get_envs()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().into_owned(),
                    v.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn commands_fix_the_environment_and_config() {
        let env = [(OsString::from("GIT_CONFIG_COUNT"), OsString::from("2"))];
        let cmd = base_command(&env);
        assert_eq!(
            args(&cmd),
            [
                "-c",
                "commit.gpgsign=false",
                "-c",
                "rerere.enabled=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.symlinks=false",
                "-c",
                "core.fsmonitor=",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.autocrlf=false",
                "-c",
                "transfer.fsckObjects=true",
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "http.keepAliveIdle=30",
                "-c",
                "http.keepAliveInterval=5",
            ]
        );
        assert_eq!(cmd.get_current_dir(), None);
        let envs = envs(&cmd);
        let removed = LOCAL_ENV_VARS.iter().chain(&PATHSPEC_ENV_VARS);
        for var in removed.filter(|&&v| v != "GIT_CONFIG_COUNT") {
            assert!(envs.contains(&((*var).to_owned(), None)), "{var}");
        }
        for set in [
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_TERMINAL_PROMPT", "0"),
            (
                "GIT_SSH_COMMAND",
                "ssh -o BatchMode=yes -o ConnectTimeout=300 -o ServerAliveInterval=15 \
                 -o ServerAliveCountMax=4",
            ),
            ("LC_ALL", "C"),
        ] {
            assert!(
                envs.contains(&(set.0.to_owned(), Some(set.1.to_owned()))),
                "{set:?}"
            );
        }
    }

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).stdin(Stdio::null());
        cmd
    }

    /// Whether process `pid` exists.
    fn alive(pid: &str) -> bool {
        Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn a_network_command_returns_its_output_and_is_no_longer_active() {
        let running = Running::default();
        let out = network_output(&mut sh("printf out; printf err >&2; exit 3"), &running).unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
        assert!(!running.is_active());

        let out = network_output(&mut sh("exit 0"), &running).unwrap();
        assert!(out.status.success());
        assert!(!running.is_active());
    }

    /// Waits up to 10 seconds for `done`, checking every 10 ms.
    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Runs `script` as a network command, stops it once `ready` holds, and returns what the
    /// command returned. Fails when the command has not ended 10 seconds after the stop.
    fn stop_once(script: &str, mut ready: impl FnMut() -> bool) -> Result<Output> {
        let running = Running::default();
        let (result_tx, result) = std::sync::mpsc::channel();
        let command = {
            let running = running.clone();
            let mut cmd = sh(script);
            std::thread::spawn(move || {
                let _ = result_tx.send(network_output(&mut cmd, &running));
            })
        };
        wait_for("the command to start", || running.is_active() && ready());
        running.stop();
        let out = result
            .recv_timeout(Duration::from_secs(10))
            .expect("the stopped command ended");
        command.join().unwrap();
        assert!(!running.is_active());
        out
    }

    #[test]
    fn stop_ends_a_network_command_and_what_it_started() {
        // `sleep` keeps the output open: the command ends only when `sleep` ends too.
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let script = format!("sleep 30 & touch '{}'; wait", started.display());
        let result = stop_once(&script, || started.exists());
        assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    }

    #[test]
    fn stop_ends_a_network_command_the_terminal_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // SIGTTIN to the whole group, as the terminal sends when a process of a background group
        // reads from it.
        let script = format!("echo $$ > '{}'; kill -TTIN 0; sleep 30", pid_file.display());
        let stopped = || {
            let Ok(pid) = std::fs::read_to_string(&pid_file) else {
                return false;
            };
            let state = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            state.stdout.starts_with(b"T")
        };
        let result = stop_once(&script, stopped);
        assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    }

    #[test]
    fn after_stop_no_network_command_starts() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let running = Running::default();
        running.stop();
        let script = format!("touch '{}'", marker.display());
        assert!(matches!(
            network_output(&mut sh(&script), &running),
            Err(Error::Quitting)
        ));
        assert!(!marker.exists());
        let git = Git::new(dir.path(), &[]).with_running(&running);
        assert!(matches!(git.fetch(), Err(Error::Quitting)));
        assert!(matches!(git.push(), Err(Error::Quitting)));
    }

    #[test]
    fn a_stopped_command_that_succeeds_keeps_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let trapped = dir.path().join("trapped");
        let script = format!(
            "trap '' TERM; touch '{}'; sleep 0.3; printf done",
            trapped.display()
        );
        let out = stop_once(&script, || trapped.exists()).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"done");
    }

    #[test]
    fn a_finished_network_command_leaves_what_it_started_running() {
        let running = Running::default();
        let script = "sleep 30 >/dev/null 2>&1 & echo $!";
        let out = network_output(&mut sh(script), &running).unwrap();
        let pid = String::from_utf8(out.stdout).unwrap();
        let pid = pid.trim();
        let left = alive(pid);
        let _ = Command::new("/bin/kill").arg(pid).status();
        assert!(left);
    }

    #[test]
    fn repository_commands_name_the_repository() {
        let git = Git::new(Path::new("/r"), &[]);
        let cmd = git.command(&["status"]);
        assert_eq!(
            args(&cmd)[FIXED_CONFIG.len()..],
            [
                "-C",
                "/r",
                "--git-dir",
                "/r/.git",
                "--work-tree",
                "/r",
                "status"
            ]
        );
    }
}

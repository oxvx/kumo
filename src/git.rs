//! Runs git commands on the data repository.
//!
//! Every command removes the variables that would point git at another repository or change how
//! pathspecs match, turns off terminal prompts, then applies `Env::git_env`. It also turns off
//! commit signing, hooks, the filesystem monitor, `core.autocrlf` and the global attributes file,
//! and checks symlinks out as plain files.

pub(crate) mod parse;

use std::ffi::OsString;
use std::fmt;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::str::FromStr;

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

/// `core.fsmonitor` is empty rather than `false`: git before 2.36 reads the value as a hook path.
const FIXED_CONFIG: [&str; 12] = [
    "-c",
    "commit.gpgsign=false",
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
];

/// Largest blob [`Git::read_blobs`] reads, in bytes.
pub const MAX_BLOB_SIZE: u64 = 16 * 1024 * 1024;

/// Files and directories in `.git` that exist while an operation is stopped halfway, and the name
/// of that operation.
const OPERATION_MARKERS: [(&str, &str); 5] = [
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("rebase-merge", "rebase"),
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

/// One item directly inside a directory of a commit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TreeItem {
    /// The file name, without the directory.
    pub name: String,
    /// Whether the item is a file or a symlink rather than a directory or a submodule.
    pub is_blob: bool,
    pub object: ObjectId,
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

/// One line of `git status --porcelain=v1`: the `XY` codes and the path.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StatusEntry {
    pub index: u8,
    pub worktree: u8,
    pub path: String,
}

/// A git working tree whose `.git` directory is directly inside it.
#[derive(Clone, Debug)]
pub struct Git {
    work_tree: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Git {
    pub fn new(work_tree: &Path, env: &[(OsString, OsString)]) -> Self {
        Self {
            work_tree: work_tree.to_path_buf(),
            env: env.to_vec(),
        }
    }

    /// Clones `url` into `dest`, naming the remote `origin`. `dest` must be absolute.
    pub fn clone_repo(url: &str, dest: &Path, env: &[(OsString, OsString)]) -> Result<Self> {
        let parent = dest.parent().unwrap_or(dest);
        let mut cmd = base_command(env);
        cmd.arg("-C").arg(parent).args([
            "clone",
            "--quiet",
            "--no-tags",
            "--origin=origin",
            "--no-recurse-submodules",
            "--",
            url,
        ]);
        let out = output(cmd.arg(dest))?;
        if !out.status.success() {
            return Err(failure("clone", &out));
        }
        Ok(Self::new(dest, env))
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
        if !exit_status("symbolic-ref", &out)? {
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

    /// The last fetched commit of `origin/<current branch>`.
    pub fn remote_head(&self) -> Result<Option<CommitId>> {
        self.verify_commit(&format!("refs/remotes/origin/{}", self.branch()?))
    }

    pub fn contains(&self, id: &CommitId) -> Result<bool> {
        Ok(self.verify_commit(id.as_str())?.is_some())
    }

    pub fn fetch(&self) -> Result<()> {
        self.run("fetch", &["fetch", "--quiet", "--no-tags", "origin"])
            .map(drop)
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
        let nothing_staged = exit_status("diff", &staged)?;
        if nothing_staged {
            return Ok(None);
        }
        let args = [
            "commit",
            "--quiet",
            "--no-verify",
            "--cleanup=whitespace",
            "-m",
            message,
        ];
        let out = self.output(&args)?;
        if !out.status.success() {
            if !self.has_identity()? {
                return Err(Error::GitIdentityMissing);
            }
            return Err(failure("commit", &out));
        }
        self.head()?
            .map(Some)
            .ok_or(Error::GitOutput { command: "commit" })
    }

    /// Merges `id` into the current branch, committing with `message` unless it fast-forwards.
    /// Renames are not detected. No merge may be in progress. A merge that cannot be committed for
    /// lack of an author is aborted.
    pub fn merge(&self, id: &CommitId, message: &str) -> Result<MergeOutcome> {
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
            id.as_str(),
        ];
        let out = self.output(&args)?;
        if out.status.success() {
            return Ok(MergeOutcome::Merged);
        }
        let in_progress = self.merge_in_progress()?;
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

    pub fn merge_in_progress(&self) -> Result<bool> {
        Ok(self.verify_commit("MERGE_HEAD")?.is_some())
    }

    pub fn merge_abort(&self) -> Result<()> {
        self.run("merge --abort", &["merge", "--abort"]).map(drop)
    }

    /// The operation stopped halfway in the repository: `merge`, `cherry-pick`, `revert` or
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

    /// The best common ancestor of `a` and `b`. `None` when they share no history.
    pub fn merge_base(&self, a: &CommitId, b: &CommitId) -> Result<Option<CommitId>> {
        let out = self.output(&["merge-base", a.as_str(), b.as_str()])?;
        if !exit_status("merge-base", &out)? {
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
        exit_status("merge-base", &self.output(&args)?)
    }

    /// Moves the current branch to `id`, keeping changes in the work tree that `id` does not
    /// touch. Fails without changing anything when a changed file would be overwritten.
    pub fn reset_keep(&self, id: &CommitId) -> Result<()> {
        self.run("reset", &["reset", "-q", "--keep", id.as_str()])
            .map(drop)
    }

    /// Pushes the current branch to `origin` and records it as the upstream.
    /// [`Error::PushRejected`] when `origin` has commits that are not here.
    pub fn push(&self) -> Result<()> {
        let args = ["push", "--porcelain", "--no-signed", "-u", "origin", "HEAD"];
        let out = self.output(&args)?;
        if out.status.success() {
            Ok(())
        } else if parse::push_rejected(&out.stdout) {
            Err(Error::PushRejected)
        } else {
            Err(failure("push", &out))
        }
    }

    /// The items directly inside directory `dir` of commit `id`. Empty when `dir` is not a
    /// directory there.
    pub fn list_dir(&self, id: &CommitId, dir: &str) -> Result<Vec<TreeItem>> {
        let pathspec = format!("{dir}/");
        let args = [
            "ls-tree",
            "-z",
            "--full-tree",
            id.as_str(),
            "--",
            pathspec.as_str(),
        ];
        parse::tree_items(&self.run("ls-tree", &args)?, &pathspec)
            .ok_or(Error::GitOutput { command: "ls-tree" })
    }

    /// The contents of the blobs `ids`, in the same order. [`Error::BlobTooLarge`] when one is
    /// larger than [`MAX_BLOB_SIZE`]; nothing is read then.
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
        if sizes.iter().any(|&size| size > MAX_BLOB_SIZE) {
            return Err(Error::BlobTooLarge);
        }
        let out = self.run_with_input("cat-file", &["cat-file", "--batch"], &input)?;
        parse::batch(&out, ids).ok_or_else(bad_output)
    }

    /// The bytes of `path` in commit `id`. `None` when the commit has no such file, including when
    /// `path` is a directory there.
    pub fn show_file(&self, id: &CommitId, path: &str) -> Result<Option<Vec<u8>>> {
        if !self.contains(id)? {
            return Err(Error::MissingCommit(id.to_string()));
        }
        let Some(object) = self.verify_object(&format!("{id}:{path}"))? else {
            return Ok(None);
        };
        let Some(blob) = self.verify_object(&format!("{object}^{{blob}}"))? else {
            return Ok(None);
        };
        self.run("cat-file", &["cat-file", "blob", &blob]).map(Some)
    }

    /// The object id `rev` names. `None` when it names nothing.
    fn verify_object(&self, rev: &str) -> Result<Option<String>> {
        let out = self.output(&["rev-parse", "-q", "--verify", rev])?;
        if !exit_status("rev-parse", &out)? {
            return Ok(None);
        }
        std::str::from_utf8(&out.stdout)
            .ok()
            .and_then(|s| s.strip_suffix('\n'))
            .map(|s| Some(s.to_owned()))
            .ok_or(Error::GitOutput {
                command: "rev-parse",
            })
    }

    /// Paths that differ between two commits.
    pub fn changed_paths(&self, from: &CommitId, to: &CommitId) -> Result<Vec<String>> {
        let args = [
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--no-ext-diff",
            from.as_str(),
            to.as_str(),
            "--",
        ];
        Ok(parse::nul_separated(&self.run("diff", &args)?))
    }

    pub fn status(&self) -> Result<Vec<StatusEntry>> {
        let args = [
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        parse::status_z(&self.run("status", &args)?).ok_or(Error::GitOutput { command: "status" })
    }

    /// How far `HEAD` and `other` have moved apart.
    pub fn divergence(&self, other: &CommitId) -> Result<Divergence> {
        let range = format!("HEAD...{other}");
        let args = ["rev-list", "--left-right", "--count", range.as_str()];
        parse::left_right_counts(&self.run("rev-list", &args)?).ok_or(Error::GitOutput {
            command: "rev-list",
        })
    }

    /// `None` when `rev` does not name a commit.
    fn verify_commit(&self, rev: &str) -> Result<Option<CommitId>> {
        let out = self.output(&["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")])?;
        if !exit_status("rev-parse", &out)? {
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

    fn run(&self, name: &'static str, args: &[&str]) -> Result<Vec<u8>> {
        let out = self.output(args)?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(failure(name, &out))
        }
    }

    fn output(&self, args: &[&str]) -> Result<Output> {
        output(&mut self.command(args))
    }

    /// [`Git::run`] with `input` on standard input.
    fn run_with_input(&self, name: &'static str, args: &[&str], input: &str) -> Result<Vec<u8>> {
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
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(failure(name, &out))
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

/// A git command with the fixed environment and configuration, before its arguments.
fn base_command(env: &[(OsString, OsString)]) -> Command {
    let mut cmd = Command::new("git");
    for var in LOCAL_ENV_VARS.iter().chain(&PATHSPEC_ENV_VARS) {
        cmd.env_remove(var);
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .envs(env.iter().map(|(key, value)| (key, value)))
        .args(FIXED_CONFIG)
        .stdin(Stdio::null());
    cmd
}

fn output(cmd: &mut Command) -> Result<Output> {
    cmd.output().map_err(Error::GitSpawn)
}

/// `true` for exit 0, `false` for exit 1, an error for any other exit.
fn exit_status(command: &'static str, out: &Output) -> Result<bool> {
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
                "core.hooksPath=/dev/null",
                "-c",
                "core.symlinks=false",
                "-c",
                "core.fsmonitor=",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.autocrlf=false",
            ]
        );
        assert_eq!(cmd.get_current_dir(), None);
        let envs = envs(&cmd);
        let removed = LOCAL_ENV_VARS.iter().chain(&PATHSPEC_ENV_VARS);
        for var in removed.filter(|&&v| v != "GIT_CONFIG_COUNT") {
            assert!(envs.contains(&((*var).to_owned(), None)), "{var}");
        }
        for set in [("GIT_CONFIG_COUNT", "2"), ("GIT_TERMINAL_PROMPT", "0")] {
            assert!(
                envs.contains(&(set.0.to_owned(), Some(set.1.to_owned()))),
                "{set:?}"
            );
        }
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

//! Merges that kumo marks as its own: one left unfinished by a stopped run is undone at the next
//! start, and a merge the user started is left alone.

use std::path::Path;

use crate::data::entry::EntryId;
use crate::data::{entry_file, store_file};
use crate::fs;
use crate::fs::atomic;
use crate::git::{CommitId, Git};
use crate::sync::Ctx;
use crate::{Error, Result};

/// Undoes a merge that `marker` names as kumo's, and refuses any other git operation in progress.
/// A marker that names no merge in progress is removed. `true` when a merge was undone.
pub(crate) fn recover(git: &Git, marker: &Path) -> Result<bool> {
    let named = fs::read_optional(marker)?.and_then(|bytes| marked_commit(&bytes));
    let operation = git.operation_in_progress()?;
    let ours = operation == Some("merge") && named.is_some() && git.merge_head()? == named;
    if ours {
        git.merge_abort()?;
    }
    fs::remove_file_if_present(marker)?;
    match operation {
        Some(operation) if !ours => Err(Error::OperationInProgress(operation)),
        _ => Ok(ours),
    }
}

/// The commit a marker names: its text without the final newline.
fn marked_commit(bytes: &[u8]) -> Option<CommitId> {
    std::str::from_utf8(bytes)
        .ok()?
        .strip_suffix('\n')?
        .parse()
        .ok()
}

/// A merge kumo started and has not committed. Dropping it uncommitted aborts the merge when
/// `MERGE_HEAD` is the upstream it started merging, and removes the marker unless that abort fails;
/// a marker left stays for [`recover`].
#[derive(Debug)]
#[must_use = "dropping a MergeSession aborts the merge"]
pub(crate) struct MergeSession<'a> {
    git: &'a Git,
    marker: &'a Path,
    upstream: CommitId,
    committed: bool,
}

impl<'a> MergeSession<'a> {
    /// Refuses any git operation in progress before writing the marker naming `upstream`, then
    /// starts merging `upstream` without committing, stopping at conflicts.
    pub(crate) fn start(ctx: &'a Ctx, upstream: &CommitId) -> Result<Self> {
        let git = ctx.git();
        git.refuse_operation_in_progress()?;
        let paths = ctx.paths();
        let marker = paths.merge.as_path();
        let named = format!("{upstream}\n");
        atomic::write_private_replacing_links(marker, named.as_bytes(), &paths.tmp)?;
        let session = Self {
            git,
            marker,
            upstream: upstream.clone(),
            committed: false,
        };
        session.git.merge_no_commit(upstream)?;
        Ok(session)
    }

    /// Makes the entry file and the store file of `id` what they are in `from`, or removes both
    /// when `from` is `None`.
    pub(crate) fn take(&self, id: EntryId, from: Option<&CommitId>) -> Result<()> {
        let (entry, store) = (entry_file(id), store_file(id));
        let paths = [entry.as_str(), store.as_str()];
        match from {
            Some(commit) => self.git.checkout_paths(commit, &paths),
            None => self.git.remove_paths(&paths),
        }
    }

    pub(crate) fn has_unmerged_paths(&self) -> Result<bool> {
        self.git.has_unmerged_paths()
    }

    /// Commits the merge with `message`, then removes the marker. A marker that cannot be removed
    /// stays for [`recover`], which removes it once no merge is in progress.
    pub(crate) fn commit(mut self, message: &str) -> Result<()> {
        self.git.commit_merge(message)?;
        self.committed = true;
        let _ = fs::remove_file_if_present(self.marker);
        Ok(())
    }
}

impl Drop for MergeSession<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let undone = match self.git.merge_head() {
            Ok(Some(merging)) if merging == self.upstream => self.git.merge_abort().is_ok(),
            Ok(_) => true,
            Err(_) => false,
        };
        if undone {
            let _ = fs::remove_file_if_present(self.marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::process::Command;

    use super::*;

    /// Runs git in `dir` with `env`; panics unless it succeeds.
    fn run(dir: &Path, env: &[(OsString, OsString)], args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        for var in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_COMMON_DIR",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_COUNT",
        ] {
            cmd.env_remove(var);
        }
        let out = cmd
            .envs(env.iter().map(|(key, value)| (key, value)))
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn dropping_a_session_leaves_a_merge_of_another_commit_alone() {
        let home = tempfile::tempdir().unwrap();
        let repo = home.path().join("repo");
        let env: Vec<(OsString, OsString)> = [
            ("HOME", home.path().as_os_str()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".as_ref()),
            ("GIT_CONFIG_NOSYSTEM", "1".as_ref()),
            ("GIT_AUTHOR_NAME", "Test".as_ref()),
            ("GIT_AUTHOR_EMAIL", "test@example.com".as_ref()),
            ("GIT_COMMITTER_NAME", "Test".as_ref()),
            ("GIT_COMMITTER_EMAIL", "test@example.com".as_ref()),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.to_owned()))
        .collect();
        run(home.path(), &env, &["init", "-q", "-b", "main", "repo"]);
        let user = |args: &[&str]| run(&repo, &env, args);
        user(&["commit", "-q", "--allow-empty", "-m", "Base"]);
        let base: CommitId = user(&["rev-parse", "HEAD"]).trim_end().parse().unwrap();
        user(&["checkout", "-q", "-b", "side"]);
        user(&["commit", "-q", "--allow-empty", "-m", "Side"]);
        user(&["checkout", "-q", "main"]);
        user(&["merge", "-q", "--no-commit", "--no-ff", "side"]);
        let side = user(&["rev-parse", "MERGE_HEAD"]);

        let git = Git::new(&repo, &env);
        let marker = home.path().join("marker");
        std::fs::write(&marker, format!("{base}\n")).unwrap();
        drop(MergeSession {
            git: &git,
            marker: &marker,
            upstream: base,
            committed: false,
        });
        assert_eq!(user(&["rev-parse", "MERGE_HEAD"]), side);
        assert!(!marker.exists());
    }
}

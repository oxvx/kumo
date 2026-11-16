//! Commits to the data repository that do not change home files.

use crate::config::MachineName;
use crate::data::entry::{Entry, EntryId};
use crate::data::meta::Meta;
use crate::data::{KUMO_PATHS, META_FILE, entry_file, store_file};
use crate::fs::atomic;
use crate::git::{CommitId, Git};
use crate::state::State;
use crate::sync::Ctx;
use crate::{Error, Result};

/// Temporary files of atomic writes that a killed run can leave at the top of the work tree.
const TEMP_FILES: &str = ":(glob).kumo-*.tmp";

/// A commit message: `subject`, a blank line and the `Machine:` trailer.
pub(crate) fn commit_message(subject: &str, machine: &MachineName) -> String {
    format!("{subject}\n\nMachine: {machine}")
}

/// Files being written to the data repository for one commit.
///
/// Dropping it before the git commit is made cleans up as [`RepoWrite::begin`] does after its
/// checks; when that cleanup fails, the next [`RepoWrite::begin`] repeats it.
#[derive(Debug)]
#[must_use = "dropping a RepoWrite discards what it wrote"]
pub struct RepoWrite<'a> {
    ctx: &'a Ctx,
    git: Git,
    parent: Option<CommitId>,
    written: Vec<String>,
    committed: bool,
}

impl<'a> RepoWrite<'a> {
    /// Refuses a git operation in progress and a detached `HEAD`, then unstages everything and
    /// makes kumo's paths match `HEAD`. Untracked and ignored files under them, and temporary files
    /// of atomic writes at the top of the work tree, are deleted.
    pub fn begin(ctx: &'a Ctx) -> Result<Self> {
        let git = ctx.git();
        if let Some(operation) = git.operation_in_progress()? {
            return Err(Error::OperationInProgress(operation));
        }
        git.branch()?;
        git.restore_to_head(&KUMO_PATHS, &[TEMP_FILES])?;
        let parent = git.head()?;
        Ok(Self {
            ctx,
            git,
            parent,
            written: Vec::new(),
            committed: false,
        })
    }

    pub fn write_store(&mut self, id: EntryId, bytes: &[u8]) -> Result<()> {
        self.write(store_file(id), bytes)
    }

    pub fn write_entry(&mut self, id: EntryId, entry: &Entry) -> Result<()> {
        self.write(entry_file(id), entry.to_toml()?.as_bytes())
    }

    pub fn write_meta(&mut self, meta: &Meta) -> Result<()> {
        self.write(META_FILE.to_owned(), meta.to_toml()?.as_bytes())
    }

    fn write(&mut self, rel: String, bytes: &[u8]) -> Result<()> {
        atomic::write_private_no_follow(&self.ctx.paths().data_repo.join(&rel), bytes)?;
        self.written.push(rel);
        Ok(())
    }

    /// Commits the written files with `subject`, then saves `state` with its base moved to the
    /// new commit when the base was the commit this one is made on. When saving `state` fails,
    /// the commit stays. [`Error::NothingToCommit`] when the written files match `HEAD`.
    pub fn commit(mut self, subject: &str, mut state: State) -> Result<CommitId> {
        let paths: Vec<&str> = self.written.iter().map(String::as_str).collect();
        self.git.stage(&paths)?;
        let id = self
            .git
            .commit(&commit_message(subject, self.ctx.machine()))?
            .ok_or(Error::NothingToCommit)?;
        self.committed = true;
        state.advance_base(self.parent.as_ref(), id.clone());
        state.save(&self.ctx.paths().state)?;
        Ok(id)
    }
}

impl Drop for RepoWrite<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self.git.restore_to_head(&KUMO_PATHS, &[TEMP_FILES]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_files_match_the_names_of_atomic_writes() {
        let pattern = format!("{}*{}", atomic::TEMP_PREFIX, atomic::TEMP_SUFFIX);
        assert_eq!(TEMP_FILES.strip_prefix(":(glob)"), Some(pattern.as_str()));
    }

    #[test]
    fn commit_message_ends_with_the_machine_trailer() {
        let machine: MachineName = "Test A".parse().unwrap();
        assert_eq!(
            commit_message("Add ~/.zshrc", &machine),
            "Add ~/.zshrc\n\nMachine: Test A"
        );
    }
}

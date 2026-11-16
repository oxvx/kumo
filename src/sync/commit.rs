//! Commits to the data repository that do not change home files.

use crate::config::MachineName;
use crate::crypto::StoreKeys;
use crate::data::codec;
use crate::data::entry::{Entry, EntryId};
use crate::data::manifest::Manifest;
use crate::data::{KUMO_PATHS, MANIFEST_FILE, entry_file, store_file};
use crate::fs::atomic;
use crate::fs::home::HomePath;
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

/// The subject of a commit that changes the stores of `paths`: `Update <path>` for one path,
/// `Update <n> files` for more.
pub(crate) fn update_subject(paths: &[&HomePath]) -> String {
    match paths {
        [path] => format!("Update {path}"),
        _ => format!("Update {} files", paths.len()),
    }
}

/// Encodes `bytes` as the store of entry `id` and checks that it decodes back.
pub(crate) fn encode_store(
    id: EntryId,
    entry: &Entry,
    keys: &StoreKeys,
    bytes: &[u8],
) -> Result<Vec<u8>> {
    let stored = codec::encode(id, entry, keys, bytes)?;
    let back = codec::decode(id, entry, keys, &stored).ok();
    if back.as_deref() != Some(bytes) {
        return Err(Error::SelfCheckFailed("store"));
    }
    Ok(stored)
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

    pub fn write_manifest(&mut self, manifest: &Manifest) -> Result<()> {
        self.write(MANIFEST_FILE.to_owned(), manifest.to_toml()?.as_bytes())
    }

    fn write(&mut self, rel: String, bytes: &[u8]) -> Result<()> {
        atomic::write_private_replacing_links(&self.ctx.paths().data_repo.join(&rel), bytes)?;
        self.written.push(rel);
        Ok(())
    }

    /// Commits the written files with `subject`, then saves `state` with its base moved to the
    /// new commit when the base was the commit this one is made on. When saving `state` fails,
    /// the commit stays. [`Error::NothingToCommit`] when the written files match `HEAD`.
    pub fn commit(mut self, subject: &str, state: &mut State) -> Result<CommitId> {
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
    fn update_subjects_name_one_path_or_count_them() {
        let a: HomePath = "~/.zshrc".parse().unwrap();
        let b: HomePath = "~/.gitconfig".parse().unwrap();
        assert_eq!(update_subject(&[&a]), "Update ~/.zshrc");
        assert_eq!(update_subject(&[&a, &b]), "Update 2 files");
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

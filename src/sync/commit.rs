//! Commits to the data repository that do not change home files, and the messages of every
//! commit kumo makes.

use crate::config::MachineName;
use crate::crypto::StoreKeys;
use crate::data::codec;
use crate::data::entry::{Encryption, Entry, EntryId};
use crate::data::manifest::Manifest;
use crate::data::{KUMO_PATHS, MANIFEST_FILE, entry_file, store_file};
use crate::fs::atomic;
use crate::fs::home::HomePath;
use crate::git::{CommitId, Git};
use crate::state::State;
use crate::sync::{Ctx, merge};
use crate::{Error, Result};

/// Temporary files of atomic writes that a killed run can leave at the top of the work tree: names
/// that start with [`atomic::TEMP_PREFIX`] and end with [`atomic::TEMP_SUFFIX`].
const TEMP_FILE_PATHSPEC: &str = ":(glob).kumo-*.tmp";

/// The subject of the commit that initializes a data repository.
pub(crate) const INIT_SUBJECT: &str = "Initialize kumo";

/// A commit message: `subject`, a blank line and the `Machine:` trailer.
pub(crate) fn commit_message(subject: &str, machine_name: &MachineName) -> String {
    format!("{subject}\n\nMachine: {machine_name}")
}

/// The subject of a commit that stops tracking `untracked` and adds `added`: `Add <path>`,
/// `Add <n> files`, `Stop tracking <path>`, `Stop tracking <n> files`, or both joined by `, add`.
pub(crate) fn files_subject(untracked: &[&HomePath], added: &[&HomePath]) -> String {
    let named = |paths: &[&HomePath]| match paths {
        [path] => path.as_str().to_owned(),
        _ => format!("{} files", paths.len()),
    };
    match (untracked.is_empty(), added.is_empty()) {
        (true, _) => format!("Add {}", named(added)),
        (false, true) => format!("Stop tracking {}", named(untracked)),
        (false, false) => format!("Stop tracking {}, add {}", named(untracked), named(added)),
    }
}

/// The subject of a commit that changes the stores of `paths`: `Update <path>` for one path,
/// `Update <n> files` for more.
pub(crate) fn update_subject(paths: &[&HomePath]) -> String {
    match paths {
        [path] => format!("Update {}", path.as_str()),
        _ => format!("Update {} files", paths.len()),
    }
}

/// The subject of a commit that changes the encryption of `path` to `to`:
/// `Change encryption of <path> to <name>`, where the name is [`Encryption::name`].
pub(crate) fn convert_subject(path: &HomePath, to: &Encryption) -> String {
    format!("Change encryption of {} to {}", path.as_str(), to.name())
}

/// The subject of the commit that merges `origin/<branch>`.
pub(crate) fn merge_subject(branch: &str) -> String {
    format!("Merge origin/{branch}")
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

/// The branch and commit of `HEAD` when an operation read the data repository, before it asked
/// anything. Apart from undoing a merge an earlier run left unfinished, reading it changes nothing
/// in the work tree or the index.
#[derive(Clone, Debug)]
pub struct StartingHead {
    branch: String,
    commit: Option<CommitId>,
}

impl StartingHead {
    /// Undoes a merge an earlier run left unfinished, refuses any other git operation in progress
    /// and a detached `HEAD`, then reads `HEAD`.
    pub fn read(ctx: &Ctx) -> Result<Self> {
        let git = ctx.git();
        merge::recover(git, &ctx.paths().merge_marker)?;
        Ok(Self {
            branch: git.branch()?,
            commit: git.head()?,
        })
    }

    /// `None` on a branch with no commits yet.
    pub fn commit(&self) -> Option<&CommitId> {
        self.commit.as_ref()
    }

    /// Refuses a git operation in progress, a detached `HEAD`, and, with [`Error::HeadMoved`], a
    /// `HEAD` that is no longer this branch and commit.
    fn check(&self, git: &Git) -> Result<()> {
        git.refuse_operation_in_progress()?;
        if git.branch()? != self.branch || git.head()? != self.commit {
            return Err(Error::HeadMoved);
        }
        Ok(())
    }

    /// Refuses a git operation in progress, a detached `HEAD` and a `HEAD` that moved from this
    /// one, then unstages everything and makes kumo's paths match `HEAD`. Untracked and ignored
    /// files under them, and temporary files of atomic writes at the top of the work tree, are
    /// deleted. Call it only after the last question of the operation.
    pub fn clean(&self, ctx: &Ctx) -> Result<()> {
        let git = ctx.git();
        self.check(git)?;
        git.restore_to_head(&KUMO_PATHS, &[TEMP_FILE_PATHSPEC])
    }
}

/// Files being written to the data repository for one commit.
///
/// Dropping it before the git commit is made cleans up as [`StartingHead::clean`] does, only when
/// its checks pass; a cleanup not done is done by the next [`StartingHead::clean`].
#[derive(Debug)]
#[must_use = "dropping a RepoWrite discards what it wrote"]
pub struct RepoWrite<'a> {
    ctx: &'a Ctx,
    start: StartingHead,
    written: Vec<String>,
    removed: Vec<EntryId>,
    committed: bool,
}

impl<'a> RepoWrite<'a> {
    /// [`StartingHead::clean`] with `start`, then an empty write. Call it only after the last
    /// question of the operation.
    pub fn begin(ctx: &'a Ctx, start: &StartingHead) -> Result<Self> {
        start.clean(ctx)?;
        Ok(Self {
            ctx,
            start: start.clone(),
            written: Vec::new(),
            removed: Vec::new(),
            committed: false,
        })
    }

    pub fn write_store_file(&mut self, id: EntryId, bytes: &[u8]) -> Result<()> {
        self.write(store_file(id), bytes)
    }

    pub fn write_entry_file(&mut self, id: EntryId, entry: &Entry) -> Result<()> {
        self.write(entry_file(id), entry.to_toml()?.as_bytes())
    }

    pub fn write_manifest(&mut self, manifest: &Manifest) -> Result<()> {
        self.write(MANIFEST_FILE.to_owned(), manifest.to_toml()?.as_bytes())
    }

    /// Removes the entry file and the store file of `id` from the index and the work tree when
    /// [`RepoWrite::commit`] runs, after its checks.
    pub fn remove_entry(&mut self, id: EntryId) {
        self.removed.push(id);
    }

    /// Writes `repo_path`, relative to the work tree.
    fn write(&mut self, repo_path: String, bytes: &[u8]) -> Result<()> {
        let path = self.ctx.paths().data_repo.join(&repo_path);
        atomic::write_private_replacing_links(&path, bytes)?;
        self.written.push(repo_path);
        Ok(())
    }

    /// Checks again what [`StartingHead::clean`] checks, then removes the entries given to
    /// [`RepoWrite::remove_entry`], commits them and the written files with `subject` and saves
    /// `state` with its base moved to the new commit when the base was the commit this one is made
    /// on. When saving `state` fails, the commit stays. [`Error::NothingToCommit`] when nothing
    /// differs from `HEAD`.
    pub fn commit(mut self, subject: &str, state: &mut State) -> Result<CommitId> {
        let paths: Vec<&str> = self.written.iter().map(String::as_str).collect();
        let git = self.ctx.git();
        self.start.check(git)?;
        for id in &self.removed {
            git.remove_paths(&[&entry_file(*id), &store_file(*id)])?;
        }
        git.stage(&paths)?;
        let commit = git
            .commit(&commit_message(subject, self.ctx.machine_name()))?
            .ok_or(Error::NothingToCommit)?;
        self.committed = true;
        state.advance_base(self.start.commit(), commit.clone());
        state.save(&self.ctx.paths().state)?;
        Ok(commit)
    }
}

impl Drop for RepoWrite<'_> {
    fn drop(&mut self) {
        let git = self.ctx.git();
        if !self.committed && self.start.check(git).is_ok() {
            let _ = git.restore_to_head(&KUMO_PATHS, &[TEMP_FILE_PATHSPEC]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::syntax::{Secrets, Syntax};

    #[test]
    fn temp_files_match_the_names_of_atomic_writes() {
        let pattern = format!("{}*{}", atomic::TEMP_PREFIX, atomic::TEMP_SUFFIX);
        assert_eq!(
            TEMP_FILE_PATHSPEC.strip_prefix(":(glob)"),
            Some(pattern.as_str())
        );
    }

    #[test]
    fn subjects_name_what_changed() {
        let a: HomePath = "~/.zshrc".parse().unwrap();
        let b: HomePath = "~/.gitconfig".parse().unwrap();
        assert_eq!(files_subject(&[], &[&a]), "Add ~/.zshrc");
        assert_eq!(files_subject(&[], &[&a, &b]), "Add 2 files");
        assert_eq!(files_subject(&[&a], &[]), "Stop tracking ~/.zshrc");
        assert_eq!(files_subject(&[&a, &b], &[]), "Stop tracking 2 files");
        assert_eq!(
            files_subject(&[&a], &[&b]),
            "Stop tracking ~/.zshrc, add ~/.gitconfig"
        );
        assert_eq!(
            files_subject(&[&a, &b], &[&a, &b, &b]),
            "Stop tracking 2 files, add 3 files"
        );
        assert_eq!(update_subject(&[&a]), "Update ~/.zshrc");
        assert_eq!(update_subject(&[&a, &b]), "Update 2 files");
        let marked: HomePath = "~/a\u{202e}b".parse().unwrap();
        assert_eq!(files_subject(&[], &[&marked]), "Add ~/a\u{202e}b");
        assert_eq!(update_subject(&[&marked]), "Update ~/a\u{202e}b");
        assert_eq!(
            convert_subject(&marked, &Encryption::None),
            "Change encryption of ~/a\u{202e}b to none"
        );
        assert_eq!(
            convert_subject(&a, &Encryption::None),
            "Change encryption of ~/.zshrc to none"
        );
        assert_eq!(
            convert_subject(&b, &Encryption::File),
            "Change encryption of ~/.gitconfig to file"
        );
        let values =
            Encryption::Values(Secrets::new(Syntax::Dotenv, vec!["API_TOKEN".to_owned()]).unwrap());
        assert_eq!(
            convert_subject(&a, &values),
            "Change encryption of ~/.zshrc to values"
        );
        assert_eq!(merge_subject("main"), "Merge origin/main");
    }

    #[test]
    fn commit_message_ends_with_the_machine_trailer() {
        let machine_name: MachineName = "Test A".parse().unwrap();
        assert_eq!(
            commit_message("Add ~/.zshrc", &machine_name),
            "Add ~/.zshrc\n\nMachine: Test A"
        );
    }
}

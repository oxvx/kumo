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
use crate::git::CommitId;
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
        [path] => path.to_string(),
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
        [path] => format!("Update {path}"),
        _ => format!("Update {} files", paths.len()),
    }
}

/// The subject of a commit that changes the encryption of `path` to `to`:
/// `Change encryption of <path> to <name>`, where the name is [`Encryption::name`].
pub(crate) fn convert_subject(path: &HomePath, to: &Encryption) -> String {
    format!("Change encryption of {path} to {}", to.name())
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

/// Files being written to the data repository for one commit.
///
/// Dropping it before the git commit is made cleans up as [`RepoWrite::begin`] does after its
/// checks; when that cleanup fails, the next [`RepoWrite::begin`] repeats it.
#[derive(Debug)]
#[must_use = "dropping a RepoWrite discards what it wrote"]
pub struct RepoWrite<'a> {
    ctx: &'a Ctx,
    parent: Option<CommitId>,
    written: Vec<String>,
    committed: bool,
}

impl<'a> RepoWrite<'a> {
    /// Undoes a merge an earlier run left unfinished, refuses any other git operation in progress
    /// and a detached `HEAD`, then unstages everything and makes kumo's paths match `HEAD`.
    /// Untracked and ignored files under them, and temporary files of atomic writes at the top of
    /// the work tree, are deleted.
    pub fn begin(ctx: &'a Ctx) -> Result<Self> {
        let git = ctx.git();
        merge::recover(git, &ctx.paths().merge_marker)?;
        git.branch()?;
        git.restore_to_head(&KUMO_PATHS, &[TEMP_FILE_PATHSPEC])?;
        let parent = git.head()?;
        Ok(Self {
            ctx,
            parent,
            written: Vec::new(),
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

    /// Removes the entry file and the store file of `id` from the index and the work tree.
    pub fn remove_entry(&mut self, id: EntryId) -> Result<()> {
        self.ctx
            .git()
            .remove_paths(&[&entry_file(id), &store_file(id)])
    }

    /// Writes `repo_path`, relative to the work tree.
    fn write(&mut self, repo_path: String, bytes: &[u8]) -> Result<()> {
        let path = self.ctx.paths().data_repo.join(&repo_path);
        atomic::write_private_replacing_links(&path, bytes)?;
        self.written.push(repo_path);
        Ok(())
    }

    /// Commits the written files with `subject`, then saves `state` with its base moved to the
    /// new commit when the base was the commit this one is made on. When saving `state` fails,
    /// the commit stays. [`Error::NothingToCommit`] when the written files match `HEAD`.
    pub fn commit(mut self, subject: &str, state: &mut State) -> Result<CommitId> {
        let paths: Vec<&str> = self.written.iter().map(String::as_str).collect();
        let git = self.ctx.git();
        git.stage(&paths)?;
        let commit = git
            .commit(&commit_message(subject, self.ctx.machine_name()))?
            .ok_or(Error::NothingToCommit)?;
        self.committed = true;
        state.advance_base(self.parent.as_ref(), commit.clone());
        state.save(&self.ctx.paths().state)?;
        Ok(commit)
    }
}

impl Drop for RepoWrite<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = self
                .ctx
                .git()
                .restore_to_head(&KUMO_PATHS, &[TEMP_FILE_PATHSPEC]);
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

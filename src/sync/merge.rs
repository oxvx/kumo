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

/// A merge kumo started and has not committed. Dropping it uncommitted aborts the merge and removes
/// the marker; when the abort fails, the marker stays for [`recover`].
#[derive(Debug)]
#[must_use = "dropping a MergeSession aborts the merge"]
pub(crate) struct MergeSession<'a> {
    git: &'a Git,
    marker: &'a Path,
    committed: bool,
}

impl<'a> MergeSession<'a> {
    /// Writes the marker naming `upstream`, then starts merging `upstream` without committing,
    /// stopping at conflicts.
    pub(crate) fn start(ctx: &'a Ctx, upstream: &CommitId) -> Result<Self> {
        let marker = ctx.paths().merge_marker.as_path();
        atomic::write_private_following_links(marker, format!("{upstream}\n").as_bytes())?;
        let session = Self {
            git: ctx.git(),
            marker,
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
            Ok(None) => true,
            Ok(Some(_)) => self.git.merge_abort().is_ok(),
            Err(_) => false,
        };
        if undone {
            let _ = fs::remove_file_if_present(self.marker);
        }
    }
}

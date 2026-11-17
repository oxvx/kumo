//! Stopping tracking an entry: its entry and store files leave the data repository, and its home
//! file stays.

use std::collections::{BTreeMap, BTreeSet};

use crate::data::entry::{Entry, EntryId};
use crate::fs::home::HomePath;
use crate::state::State;
use crate::sync::commit::RepoWrite;
use crate::{Error, Result};

/// The paths of `ids` in `entries`, in the same order. [`Error::NotTracked`] when one is missing
/// and [`Error::SelectedTwice`] when one is given twice.
pub(crate) fn paths(entries: &BTreeMap<EntryId, Entry>, ids: &[EntryId]) -> Result<Vec<HomePath>> {
    let mut seen = BTreeSet::new();
    ids.iter()
        .map(|id| {
            let path = entries
                .get(id)
                .map(|entry| entry.path.clone())
                .ok_or(Error::NotTracked)?;
            if !seen.insert(*id) {
                return Err(Error::SelectedTwice {
                    path: path.to_string(),
                });
            }
            Ok(path)
        })
        .collect()
}

/// Removes the files of `id` with `repo_write` and its recorded hash from `state`.
pub(crate) fn remove(repo_write: &mut RepoWrite<'_>, state: &mut State, id: EntryId) -> Result<()> {
    repo_write.remove_entry(id)?;
    state.recorded.remove(&id);
    Ok(())
}

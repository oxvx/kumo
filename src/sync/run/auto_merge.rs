//! Merging a conflicting entry's two versions line by line, before asking which one to keep.

use crate::crypto::{ContentHash, StoreKeys};
use crate::data::codec;
use crate::data::entry::{Entry, EntryId};
use crate::git::Git;
use crate::state::State;
use crate::sync::detect;
use crate::sync::layout::{self, EntryTree};
use crate::sync::three_way;

use super::{Part, Sides};

/// The merge of a repository conflict, both sides committed differently: the committed content
/// merged with the upstream's against the merge base's, then, when the home file differs from the
/// committed content, the home file merged with that against the committed content. `None`, to ask
/// instead, when a side removed the entry, the two sides' entries differ, the merge base has no
/// such entry or its store cannot be read, either merge fails, or the entry cannot encode the
/// result; and when the home file differs from the committed content and the content recorded at
/// the last sync is not the committed content. `at_head` and `at_upstream` must be decoded.
pub(super) fn repository(
    git: &Git,
    keys: &StoreKeys,
    id: EntryId,
    sides: &Sides,
    at_head: &Part,
    at_upstream: &Part,
    state: &State,
) -> Option<Vec<u8>> {
    let entry = at_head.entries.get(&id)?;
    if at_upstream.entries.get(&id) != Some(entry) {
        return None;
    }
    let committed = at_head.content(id);
    let local = at_head.home_file(id).map(|file| file.bytes.as_slice());
    let synced_committed =
        detect::recorded_hash(state, id, entry) == Some(ContentHash::of(committed));
    if local.is_some_and(|bytes| bytes != committed) && !synced_committed {
        return None;
    }
    let (_, base) = decoded(git, keys, &sides.merge_base_tree, id)?;
    let committed_merged = three_way::merge(&base, committed, at_upstream.content(id))?;
    let merged = match local {
        Some(local) if local != committed => three_way::merge(committed, local, &committed_merged)?,
        _ => committed_merged,
    };
    codec::check_encodable(entry, &merged).ok()?;
    Some(merged)
}

/// The merge of a home conflict: the home file merged with the predicted content against the
/// content recorded at the last sync, read from the store of [`State::base_commit`] or else of the
/// merge base where its hash matches. `None`, to ask instead, when nothing is recorded, neither
/// store has the recorded content under the predicted entry, the versions do not merge, the result
/// is `HEAD`'s content but not the predicted content, or the entry cannot encode the result.
/// `predicted` must be decoded.
pub(super) fn home(
    git: &Git,
    keys: &StoreKeys,
    id: EntryId,
    sides: &Sides,
    predicted: &Part,
    state: &State,
) -> Option<Vec<u8>> {
    let entry = &predicted.entries[&id];
    let local = &predicted.home_file(id)?.bytes;
    let theirs = predicted.content(id);
    let recorded = detect::recorded_hash(state, id, entry)?;
    let at_base_commit = state
        .base_commit
        .as_ref()
        .and_then(|commit| layout::read_merge_base(git, commit).ok())
        .map(|view| view.tree);
    let base = [at_base_commit.as_ref(), Some(&sides.merge_base_tree)]
        .into_iter()
        .flatten()
        .filter_map(|tree| decoded(git, keys, tree, id))
        .find(|(base_entry, content)| ContentHash::of(content) == recorded && base_entry == entry)
        .map(|(_, content)| content)?;
    let merged = three_way::merge(&base, local, theirs)?;
    if merged != theirs
        && decoded(git, keys, &sides.head_tree, id).is_some_and(|(_, head)| head == merged)
    {
        return None;
    }
    codec::check_encodable(entry, &merged).ok()?;
    Some(merged)
}

/// The entry `id` of `tree` and its decoded store; `None` when `tree` has no such entry or it
/// cannot be read or decoded.
fn decoded(git: &Git, keys: &StoreKeys, tree: &EntryTree, id: EntryId) -> Option<(Entry, Vec<u8>)> {
    let tree = detect::subtree(tree, &[id]);
    let mut entries = detect::read_entries(git, &tree).ok()?;
    let mut contents = detect::decode_all(git, &tree, &entries, keys).ok()?;
    Some((entries.remove(&id)?, contents.remove(&id)?))
}

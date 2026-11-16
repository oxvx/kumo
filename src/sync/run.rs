//! The sync: fetch, check the remote, judge every entry, then commit, merge, write and push.

use std::collections::BTreeMap;

use crate::crypto::sealed::SealedKey;
use crate::crypto::{ContentHash, StoreKeys};
use crate::data::MANIFEST_FILE;
use crate::data::entry::{Entry, EntryId};
use crate::data::manifest::Manifest;
use crate::fs::home::{HomeFile, HomePath, check_write_target};
use crate::git::{CommitId, Git, MergeOutcome};
use crate::state::State;
use crate::sync::apply::{self, HomeWrite};
use crate::sync::commit::{RepoWrite, commit_message, encode_store, merge_subject, update_subject};
use crate::sync::detect::{self, Decision, EntryTree};
use crate::sync::{Ctx, Prompts, Session, SyncOutcome, SyncPlan};
use crate::{Error, Result};

/// Syncs the data repository with `origin`, and the home files with the data repository: fetches,
/// checks the remote's `kumo.toml`, predicts the merge, judges every entry, asks to confirm, then
/// commits the home files to send, merges, writes the home files to receive and pushes.
///
/// Every entry is judged before anything changes: when one conflicts, nothing is committed,
/// written or pushed. Nothing is asked when already up to date. Confirmation is asked when there
/// is anything to send, receive or forget, when the commits differ, or when there is no upstream.
pub fn run_sync(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
) -> Result<SyncOutcome> {
    let repo_write = RepoWrite::begin(ctx)?;
    let git = ctx.git();
    git.fetch()?;
    let sides = Sides::read(git)?;
    if !sides.conflict_paths.is_empty() {
        return Ok(SyncOutcome::LocalConflicts(sides.conflict_paths));
    }

    let home = &ctx.env().home;
    let data_repo = &ctx.paths().data_repo;
    let entries = detect::read_entries(git, &sides.predicted_tree)?;
    let home_files = detect::read_home_files(&entries, home, data_repo)?;
    detect::check_duplicates(&entries, &home_files)?;
    let mut state = State::load(&ctx.paths().state)?;
    if is_up_to_date(&sides, &state, &entries, &home_files) {
        save_last_sync(ctx, &mut state)?;
        return Ok(SyncOutcome::UpToDate);
    }

    let keys = match &sides.sealed_key {
        Some(sealed_key) if !entries.is_empty() => {
            let Some(keys) = session.unlock(sealed_key, prompts)? else {
                return Ok(SyncOutcome::Cancelled);
            };
            Some(keys)
        }
        _ => None,
    };
    let contents = match keys {
        Some(keys) => detect::decode_all(git, &sides.predicted_tree, &entries, keys)?,
        None => BTreeMap::new(),
    };
    let mut actions = Actions::collect(&sides, &entries, &home_files, &contents, &state);
    if !actions.conflicts.is_empty() {
        return Ok(SyncOutcome::LocalConflicts(actions.conflicts));
    }
    for write in &actions.to_write {
        check_write_target(&write.path, home, data_repo)?;
    }
    if let Some(upstream) = &sides.upstream {
        let divergence = git.divergence(upstream)?;
        actions.plan.divergence =
            (divergence.ahead > 0 || divergence.behind > 0).then_some(divergence);
    }
    if (!actions.plan.is_empty() || sides.upstream.is_none()) && !prompts.confirm(&actions.plan) {
        return Ok(SyncOutcome::Cancelled);
    }

    if let Some(keys) = keys.filter(|_| !actions.to_send.is_empty()) {
        commit_sends(repo_write, keys, &actions.to_send, &mut state)?;
    } else {
        drop(repo_write);
    }
    if !merge_upstream(ctx, git, &sides)? {
        return Ok(SyncOutcome::MergeConflict);
    }
    let Actions {
        plan,
        to_write,
        to_record,
        to_forget,
        ..
    } = actions;
    apply::apply_actions(ctx, &mut state, &to_forget, &to_record, &to_write)?;
    let head = git.head()?;
    state.base_commit.clone_from(&head);
    state.save(&ctx.paths().state)?;
    if sides.upstream != head {
        git.push()?;
    }
    save_last_sync(ctx, &mut state)?;
    Ok(SyncOutcome::Synced(plan))
}

/// The data repository and its upstream after fetching, and the merge predicted from them.
struct Sides {
    /// `HEAD` when the sync started.
    head_at_start: CommitId,
    upstream: Option<CommitId>,
    /// The sealed key after the merge.
    sealed_key: Option<SealedKey>,
    /// The entries at the merge base. The head's when there is no upstream.
    merge_base_tree: EntryTree,
    /// The entries at the upstream. The head's when there is no upstream.
    upstream_tree: EntryTree,
    /// The entries after the merge. Empty when there are conflicts.
    predicted_tree: EntryTree,
    /// The paths of the entries both sides changed differently.
    conflict_paths: Vec<HomePath>,
}

impl Sides {
    fn read(git: &Git) -> Result<Self> {
        let head = git.head()?.ok_or(Error::NotADataRepo)?;
        let upstream = git.upstream_head()?;
        let head_key = sealed_key_at(git, &head)?;
        let head_tree = detect::entry_tree(git, &head)?;
        let (sealed_key, merge_base_tree, upstream_tree) = match &upstream {
            Some(upstream) => {
                let upstream_key = sealed_key_at(git, upstream)?;
                let merge_base = git
                    .merge_base(&head, upstream)?
                    .ok_or(Error::UnrelatedHistories)?;
                let base_key = sealed_key_at(git, &merge_base)?;
                (
                    merge_sealed_keys(base_key.as_ref(), head_key, upstream_key)?,
                    detect::entry_tree(git, &merge_base)?,
                    detect::entry_tree(git, upstream)?,
                )
            }
            None => (head_key, head_tree.clone(), head_tree.clone()),
        };
        let prediction = detect::predict_merge(&merge_base_tree, &head_tree, &upstream_tree);
        let conflict_paths =
            conflict_paths(git, &head_tree, &upstream_tree, &prediction.conflict_ids)?;
        let predicted_tree = if conflict_paths.is_empty() {
            prediction.tree
        } else {
            EntryTree::new()
        };
        if !predicted_tree.is_empty() && sealed_key.is_none() {
            return Err(Error::InvalidManifest(
                "entries exist but there is no sealed key",
            ));
        }
        Ok(Self {
            head_at_start: head,
            upstream,
            sealed_key,
            merge_base_tree,
            upstream_tree,
            predicted_tree,
            conflict_paths,
        })
    }
}

/// A home file to commit.
struct HomeSend<'a> {
    id: EntryId,
    entry: &'a Entry,
    bytes: &'a [u8],
}

/// What to do with every entry.
#[derive(Default)]
struct Actions<'a> {
    plan: SyncPlan,
    to_send: Vec<HomeSend<'a>>,
    to_write: Vec<HomeWrite>,
    /// Entries whose home files already have the predicted content, with that content's hash.
    to_record: Vec<(EntryId, HomePath, ContentHash)>,
    /// Recorded entries the merge removes.
    to_forget: Vec<EntryId>,
    conflicts: Vec<HomePath>,
}

impl<'a> Actions<'a> {
    /// Judges every entry of the predicted merge, whose parsed entries, home files and decoded
    /// contents are `entries`, `home_files` and `contents`.
    fn collect(
        sides: &Sides,
        entries: &'a BTreeMap<EntryId, Entry>,
        home_files: &'a BTreeMap<EntryId, Option<HomeFile>>,
        contents: &BTreeMap<EntryId, Vec<u8>>,
        state: &State,
    ) -> Self {
        let mut actions = Self::default();
        for (id, entry) in entries {
            let content = contents.get(id).expect("every predicted entry is decoded");
            let local = home_files
                .get(id)
                .expect("every predicted entry's home file is read")
                .as_ref();
            let predicted_hash = ContentHash::of(content);
            let local_hash = local.map(|file| ContentHash::of(&file.bytes));
            let recorded_hash = detect::recorded_hash(state, *id, entry);
            let upstream_changed = sides.upstream_tree.get(id) != sides.merge_base_tree.get(id);
            let decision =
                detect::judge(local_hash, recorded_hash, predicted_hash, upstream_changed);
            match (decision, local) {
                (Decision::RecordHash, _) => {
                    actions
                        .to_record
                        .push((*id, entry.path.clone(), predicted_hash));
                }
                (Decision::WriteHome, _) => {
                    actions.plan.receive.push(entry.path.clone());
                    actions.to_write.push(HomeWrite {
                        id: *id,
                        path: entry.path.clone(),
                        permissions: entry.permissions,
                        bytes: content.clone(),
                        judged_hash: local_hash,
                    });
                }
                (Decision::Send, Some(file)) => {
                    actions.plan.send.push(entry.path.clone());
                    actions.to_send.push(HomeSend {
                        id: *id,
                        entry,
                        bytes: &file.bytes,
                    });
                }
                (Decision::Send, None) | (Decision::Conflict, _) => {
                    actions.conflicts.push(entry.path.clone());
                }
            }
        }
        for (id, recorded) in &state.recorded {
            if !entries.contains_key(id) {
                actions.to_forget.push(*id);
                actions.plan.forget.push(recorded.path.clone());
            }
        }
        actions
    }
}

/// Encodes and commits `sends` with `repo_write`, recording them in `state`.
fn commit_sends(
    mut repo_write: RepoWrite<'_>,
    keys: &StoreKeys,
    sends: &[HomeSend<'_>],
    state: &mut State,
) -> Result<()> {
    for send in sends {
        let stored = encode_store(send.id, send.entry, keys, send.bytes)?;
        repo_write.write_store(send.id, &stored)?;
        state.record(send.id, &send.entry.path, ContentHash::of(send.bytes));
    }
    let paths: Vec<&HomePath> = sends.iter().map(|send| &send.entry.path).collect();
    repo_write.commit(&update_subject(&paths), state).map(drop)
}

/// Merges the upstream unless `HEAD` already contains it, then checks that the merge gave the
/// predicted entries and sealed key; when it did not, or the check failed, `HEAD` goes back to the
/// commit before the merge. `false` when git stopped on a conflict; the merge is aborted then.
fn merge_upstream(ctx: &Ctx, git: &Git, sides: &Sides) -> Result<bool> {
    let Some(upstream) = &sides.upstream else {
        return Ok(true);
    };
    let head_before_merge = git.head()?.ok_or(Error::NotADataRepo)?;
    if git.is_ancestor(upstream, &head_before_merge)? {
        return Ok(true);
    }
    let message = commit_message(&merge_subject(&git.branch()?), ctx.machine_name());
    if git.merge(upstream, &message)? == MergeOutcome::Conflicted {
        git.merge_abort()?;
        return Ok(false);
    }
    match merged_as_predicted(git, sides, &head_before_merge) {
        Ok(true) => Ok(true),
        verdict => {
            git.reset_keep(&head_before_merge)?;
            verdict?;
            Err(Error::UnexpectedMerge)
        }
    }
}

/// Whether `HEAD`, the merge made on `head_before_merge`, has the predicted entries and sealed key.
fn merged_as_predicted(git: &Git, sides: &Sides, head_before_merge: &CommitId) -> Result<bool> {
    let ours = detect::entry_tree(git, head_before_merge)?;
    let expected = detect::predict_merge(&sides.merge_base_tree, &ours, &sides.upstream_tree);
    let merged_head = git.head()?.ok_or(Error::NotADataRepo)?;
    Ok(expected.conflict_ids.is_empty()
        && detect::entry_tree(git, &merged_head)? == expected.tree
        && sealed_key_at(git, &merged_head)? == sides.sealed_key)
}

/// Saves `state` with the time of this sync as `last_sync`.
fn save_last_sync(ctx: &Ctx, state: &mut State) -> Result<()> {
    state.set_last_sync(ctx.env().now());
    state.save(&ctx.paths().state)
}

/// The sealed key a merge gives, from the keys at the merge base, here and at the upstream.
/// [`Error::SealedKeyConflict`] when both sides changed it differently.
fn merge_sealed_keys(
    base: Option<&SealedKey>,
    ours: Option<SealedKey>,
    theirs: Option<SealedKey>,
) -> Result<Option<SealedKey>> {
    if ours == theirs || base == theirs.as_ref() {
        Ok(ours)
    } else if base == ours.as_ref() {
        Ok(theirs)
    } else {
        Err(Error::SealedKeyConflict)
    }
}

/// The sealed key in the `kumo.toml` of `commit`, which must be in a format this build reads.
fn sealed_key_at(git: &Git, commit: &CommitId) -> Result<Option<SealedKey>> {
    let bytes = git
        .show_file(commit, MANIFEST_FILE)?
        .ok_or(Error::NotADataRepo)?;
    Ok(Manifest::from_toml_bytes(&bytes)?.sealed_key)
}

/// The paths of the entries `ids` in `ours`, or in `theirs` for those `ours` does not have.
fn conflict_paths(
    git: &Git,
    ours: &EntryTree,
    theirs: &EntryTree,
    ids: &[EntryId],
) -> Result<Vec<HomePath>> {
    let only_ids = |tree: &EntryTree| -> EntryTree {
        tree.iter()
            .filter(|(id, _)| ids.contains(id))
            .map(|(id, blobs)| (*id, blobs.clone()))
            .collect()
    };
    let ours = detect::read_entries(git, &only_ids(ours))?;
    let theirs = detect::read_entries(git, &only_ids(theirs))?;
    Ok(ids
        .iter()
        .filter_map(|id| ours.get(id).or_else(|| theirs.get(id)))
        .map(|entry| entry.path.clone())
        .collect())
}

/// Whether `HEAD`, the upstream and the state's base are the same commit, and the state records,
/// for exactly the entries there, the paths they have and the content their home files have.
fn is_up_to_date(
    sides: &Sides,
    state: &State,
    entries: &BTreeMap<EntryId, Entry>,
    home_files: &BTreeMap<EntryId, Option<HomeFile>>,
) -> bool {
    let head = Some(&sides.head_at_start);
    sides.upstream.as_ref() == head
        && state.base_commit.as_ref() == head
        && state.recorded.keys().eq(entries.keys())
        && entries.iter().all(|(id, entry)| {
            let local = home_files
                .get(id)
                .and_then(Option::as_ref)
                .map(|f| ContentHash::of(&f.bytes));
            local.is_some() && local == detect::recorded_hash(state, *id, entry)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::SecretString;
    use crate::crypto::kdf::test_kdf;

    fn key() -> SealedKey {
        let passphrase = SecretString::from("p");
        SealedKey::create(&passphrase, test_kdf()).unwrap().0
    }

    #[test]
    fn sealed_keys_merge_three_ways() {
        let (a, b) = (Some(key()), Some(key()));
        for (base, ours, theirs, expected) in [
            (None, None, None, None),
            (None, a.clone(), None, a.clone()),
            (None, None, a.clone(), a.clone()),
            (None, a.clone(), a.clone(), a.clone()),
            (a.clone(), a.clone(), None, None),
            (a.clone(), None, a.clone(), None),
            (a.clone(), a.clone(), b.clone(), b.clone()),
            (a.clone(), b.clone(), a.clone(), b.clone()),
        ] {
            assert_eq!(
                merge_sealed_keys(base.as_ref(), ours, theirs).unwrap(),
                expected
            );
        }
        for (base, ours, theirs) in [(None, a.clone(), b.clone()), (a.clone(), b.clone(), None)] {
            assert!(matches!(
                merge_sealed_keys(base.as_ref(), ours, theirs),
                Err(Error::SealedKeyConflict)
            ));
        }
    }
}

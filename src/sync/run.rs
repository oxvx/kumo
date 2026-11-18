//! The sync: fetch, check the remote, judge every entry and ask about conflicts, then commit,
//! merge, write and push.

use std::collections::BTreeMap;
use std::path::Path;

use crate::crypto::sealed::SealedKey;
use crate::crypto::{ContentHash, StoreKeys};
use crate::data::entry::{Entry, EntryId};
use crate::fs::home::{HomeFile, HomePath, backup_path, check_backup_target, check_write_target};
use crate::git::{CommitId, Git, MergeOutcome};
use crate::state::State;
use crate::sync::apply::{self, HomeWrite};
use crate::sync::commit::{RepoWrite, commit_message, encode_store, merge_subject, update_subject};
use crate::sync::detect::{self, Decision, EntryTree};
use crate::sync::merge::MergeSession;
use crate::sync::{
    Choice, Conflict, ConflictKind, Ctx, Prompts, Resolved, Session, SyncOutcome, SyncPlan,
    Version, sealed_key_at,
};
use crate::{Error, Result};

/// Syncs the data repository with `origin`, and the home files with the data repository.
///
/// Every entry is judged, and the version to keep of every conflicting entry is asked for, before
/// anything changes; cancelling any question changes nothing. A copy of a home file whose path is
/// the path of a synced entry is refused before anything changes. Nothing is asked when already
/// up to date. Confirmation is asked when there is anything to send, receive, forget or resolve,
/// when the commits differ, or when there is no upstream. When every home file is applied without
/// error, [`State::base_commit`] moves to `HEAD`.
pub fn run_sync(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
) -> Result<SyncOutcome> {
    let repo_write = RepoWrite::begin(ctx)?;
    let git = ctx.git();
    git.fetch()?;
    let sides = Sides::read(git)?;

    let home = &ctx.env().home;
    let data_repo = &ctx.paths().data_repo;
    let mut clean = Part::read(git, sides.clean_tree.clone(), home, data_repo)?;
    detect::check_duplicates(clean.pairs())?;
    let conflicting = |tree| detect::subtree(tree, &sides.conflict_ids);
    let mut ours = Part::read(git, conflicting(&sides.head_tree), home, data_repo)?;
    let mut theirs = Part::read(git, conflicting(&sides.upstream_tree), home, data_repo)?;
    let mut state = State::load(&ctx.paths().state)?;
    if is_up_to_date(&sides, &state, &clean) {
        save_last_sync(ctx, &mut state)?;
        return Ok(SyncOutcome::UpToDate);
    }

    let keys = match &sides.sealed_key {
        Some(sealed_key) if !clean.entries.is_empty() || !sides.conflict_ids.is_empty() => {
            let Some(keys) = session.unlock(sealed_key, prompts)? else {
                return Ok(SyncOutcome::Cancelled);
            };
            Some(keys)
        }
        _ => None,
    };
    if let Some(keys) = keys {
        for part in [&mut clean, &mut ours, &mut theirs] {
            part.decode(git, keys)?;
        }
    }
    let mut actions = Actions::collect(&sides, &clean, &state);
    for (id, kind) in questions(&sides, &clean, &ours, &theirs, &actions) {
        let conflict = match kind {
            ConflictKind::Repository => repository_conflict(id, &ours, &theirs),
            ConflictKind::Home => home_conflict(id, &clean),
        };
        let Some(choice) = prompts.resolve(&conflict) else {
            return Ok(SyncOutcome::Cancelled);
        };
        match kind {
            ConflictKind::Repository => {
                actions.resolve_repository(id, choice, &ours, &theirs, &state)?;
            }
            ConflictKind::Home => actions.resolve_home(id, choice, &sides, &clean)?,
        }
    }
    let kept = sides.conflict_ids.iter().filter_map(|id| {
        let part = match actions.choices.get(id)? {
            Choice::Mine => &ours,
            Choice::Theirs => &theirs,
        };
        Some((part.entries.get(id)?, part.home_file(*id)))
    });
    let synced: Vec<_> = clean.pairs().chain(kept).collect();
    detect::check_duplicates(synced.iter().copied())?;
    detect::check_backup_paths(
        synced.iter().map(|(entry, _)| &entry.path),
        actions
            .to_write
            .iter()
            .filter_map(|write| write.backup.as_ref()),
    )?;
    for write in &actions.to_write {
        check_write_target(&write.path, home, data_repo)?;
        if let Some(backup) = &write.backup {
            check_backup_target(backup, home, data_repo)?;
        }
    }
    if let Some(upstream) = &sides.upstream {
        actions.plan.divergence = Some(git.divergence(upstream)?);
    }
    if !actions.plan.is_empty() && !prompts.confirm(&actions.plan) {
        return Ok(SyncOutcome::Cancelled);
    }

    if let Some(keys) = keys.filter(|_| !actions.to_send.is_empty()) {
        commit_sends(repo_write, keys, &actions.to_send, &mut state)?;
    } else {
        drop(repo_write);
    }
    if !merge_upstream(ctx, git, &sides, &actions.choices)? {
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
    head_tree: EntryTree,
    /// The entries at the upstream. The head's when there is no upstream.
    upstream_tree: EntryTree,
    /// The entries after the merge, without `conflict_ids`.
    clean_tree: EntryTree,
    /// Entries both sides changed differently.
    conflict_ids: Vec<EntryId>,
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
        let has_entries = !(prediction.tree.is_empty() && prediction.conflict_ids.is_empty());
        if has_entries && sealed_key.is_none() {
            return Err(Error::InvalidManifest(
                "entries exist but there is no sealed key",
            ));
        }
        Ok(Self {
            head_at_start: head,
            upstream,
            sealed_key,
            merge_base_tree,
            head_tree,
            upstream_tree,
            clean_tree: prediction.tree,
            conflict_ids: prediction.conflict_ids,
        })
    }
}

/// The entries of one tree, with their home files and, once decoded, their contents.
struct Part {
    tree: EntryTree,
    entries: BTreeMap<EntryId, Entry>,
    home_files: BTreeMap<EntryId, Option<HomeFile>>,
    contents: BTreeMap<EntryId, Vec<u8>>,
}

impl Part {
    fn read(git: &Git, tree: EntryTree, home: &Path, data_repo: &Path) -> Result<Self> {
        let entries = detect::read_entries(git, &tree)?;
        let home_files = detect::read_home_files(&entries, home, data_repo)?;
        Ok(Self {
            tree,
            entries,
            home_files,
            contents: BTreeMap::new(),
        })
    }

    fn decode(&mut self, git: &Git, keys: &StoreKeys) -> Result<()> {
        self.contents = detect::decode_all(git, &self.tree, &self.entries, keys)?;
        Ok(())
    }

    fn home_file(&self, id: EntryId) -> Option<&HomeFile> {
        self.home_files.get(&id).and_then(Option::as_ref)
    }

    fn content(&self, id: EntryId) -> &[u8] {
        self.contents
            .get(&id)
            .expect("every entry of a part is decoded")
    }

    /// Every entry with its home file.
    fn pairs(&self) -> impl Iterator<Item = (&Entry, Option<&HomeFile>)> {
        self.entries
            .iter()
            .map(|(id, entry)| (entry, self.home_file(*id)))
    }
}

/// The conflicts to ask about, in the order of their paths.
fn questions(
    sides: &Sides,
    clean: &Part,
    ours: &Part,
    theirs: &Part,
    actions: &Actions<'_>,
) -> Vec<(EntryId, ConflictKind)> {
    let repository = sides.conflict_ids.iter().map(|id| {
        let entry = ours.entries.get(id).or_else(|| theirs.entries.get(id));
        let path = &entry.expect("a conflict has a side").path;
        (path, *id, ConflictKind::Repository)
    });
    let home = actions
        .home_conflicts
        .iter()
        .map(|id| (&clean.entries[id].path, *id, ConflictKind::Home));
    let mut questions: Vec<_> = repository.chain(home).collect();
    questions.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    questions
        .into_iter()
        .map(|(_, id, kind)| (id, kind))
        .collect()
}

/// This machine's version, the home file or else the committed content, and the remote's.
fn repository_conflict(id: EntryId, ours: &Part, theirs: &Part) -> Conflict {
    let mine = ours.entries.get(&id).map(|entry| Version {
        entry: entry.clone(),
        bytes: ours
            .home_file(id)
            .map_or_else(|| ours.content(id), |file| &file.bytes)
            .to_vec(),
    });
    let theirs = theirs.entries.get(&id).map(|entry| Version {
        entry: entry.clone(),
        bytes: theirs.content(id).to_vec(),
    });
    Conflict {
        kind: ConflictKind::Repository,
        mine,
        theirs,
    }
}

/// The home file against the predicted content, both under the predicted entry.
fn home_conflict(id: EntryId, clean: &Part) -> Conflict {
    let entry = &clean.entries[&id];
    let file = clean
        .home_file(id)
        .expect("a home conflict has a home file");
    let version = |bytes: &[u8]| Version {
        entry: entry.clone(),
        bytes: bytes.to_vec(),
    };
    Conflict {
        kind: ConflictKind::Home,
        mine: Some(version(&file.bytes)),
        theirs: Some(version(clean.content(id))),
    }
}

/// A home file to commit.
struct HomeSend<'a> {
    id: EntryId,
    entry: &'a Entry,
    bytes: &'a [u8],
    /// Whether to commit `entry` too, because `HEAD` has another one.
    with_entry: bool,
}

/// What to do with every entry.
#[derive(Default)]
struct Actions<'a> {
    plan: SyncPlan,
    to_send: Vec<HomeSend<'a>>,
    to_write: Vec<HomeWrite>,
    /// Entries whose home files already have the content they keep, with that content's hash.
    to_record: Vec<(EntryId, HomePath, ContentHash)>,
    /// Recorded entries the merge removes.
    to_forget: Vec<EntryId>,
    /// Predicted entries whose home file differs from the predicted content and is not known to be
    /// unchanged since the last sync.
    home_conflicts: Vec<EntryId>,
    /// The version kept of each conflicting entry.
    choices: BTreeMap<EntryId, Choice>,
}

impl<'a> Actions<'a> {
    /// Judges every entry of the predicted merge, which `clean` holds decoded.
    fn collect(sides: &Sides, clean: &'a Part, state: &State) -> Self {
        let mut actions = Self::default();
        for (id, entry) in &clean.entries {
            let content = clean.content(*id);
            let local = clean.home_file(*id);
            let predicted_hash = ContentHash::of(content);
            let local_hash = local.map(|file| ContentHash::of(&file.bytes));
            let recorded_hash = detect::recorded_hash(state, *id, entry);
            let upstream_changed = sides.upstream_tree.get(id) != sides.merge_base_tree.get(id);
            match detect::judge(local_hash, recorded_hash, predicted_hash, upstream_changed) {
                Decision::RecordHash => actions.record(*id, entry, predicted_hash),
                Decision::WriteHome => actions.write(*id, entry, content, local_hash, None),
                Decision::Send => {
                    let file = local.expect("a missing home file is written, not sent");
                    actions.send(*id, entry, &file.bytes, false);
                }
                Decision::Conflict => actions.home_conflicts.push(*id),
            }
        }
        for (id, recorded) in &state.recorded {
            if !clean.entries.contains_key(id) && !sides.conflict_ids.contains(id) {
                actions.to_forget.push(*id);
                actions.plan.forget.push(recorded.path.clone());
            }
        }
        actions
    }

    /// Keeps `choice` of an entry both sides committed differently: forgets it when that side
    /// removed it, else makes the home file that side's content, or sends the home file when
    /// keeping this machine's version. The home file is backed up when the remote's content
    /// replaces something not committed on this machine.
    fn resolve_repository(
        &mut self,
        id: EntryId,
        choice: Choice,
        ours: &'a Part,
        theirs: &'a Part,
        state: &State,
    ) -> Result<()> {
        self.choices.insert(id, choice);
        let (kept, other) = match choice {
            Choice::Mine => (ours, theirs),
            Choice::Theirs => (theirs, ours),
        };
        let Some(entry) = kept.entries.get(&id) else {
            let mut path = &other.entries[&id].path;
            if let Some(recorded) = state.recorded.get(&id) {
                self.to_forget.push(id);
                self.plan.forget.push(recorded.path.clone());
                path = &recorded.path;
            }
            self.resolved(path, choice, true, None);
            return Ok(());
        };
        let content = kept.content(id);
        let mut backup = None;
        match kept.home_file(id) {
            None => self.write(id, entry, content, None, None),
            Some(file) if file.bytes == content => {
                self.record(id, entry, ContentHash::of(content));
            }
            Some(file) if choice == Choice::Mine => self.send(id, entry, &file.bytes, false),
            Some(file) => {
                let committed_here =
                    ours.entries.contains_key(&id) && ours.content(id) == file.bytes;
                backup = (!committed_here)
                    .then(|| backup_path(&entry.path))
                    .transpose()?;
                let local_hash = Some(ContentHash::of(&file.bytes));
                self.write(id, entry, content, local_hash, backup.clone());
            }
        }
        self.resolved(&entry.path, choice, false, backup);
        Ok(())
    }

    /// Keeps `choice` of a predicted entry whose home file conflicts: sends the home file, or
    /// writes the predicted content after backing the home file up.
    fn resolve_home(
        &mut self,
        id: EntryId,
        choice: Choice,
        sides: &Sides,
        clean: &'a Part,
    ) -> Result<()> {
        let entry = &clean.entries[&id];
        let file = clean
            .home_file(id)
            .expect("a home conflict has a home file");
        let mut backup = None;
        match choice {
            Choice::Mine => {
                self.choices.insert(id, choice);
                let blob = |tree: &EntryTree| tree.get(&id).map(|blobs| blobs.entry_blob.clone());
                let with_entry = blob(&sides.head_tree) != blob(&sides.clean_tree);
                self.send(id, entry, &file.bytes, with_entry);
            }
            Choice::Theirs => {
                let local_hash = Some(ContentHash::of(&file.bytes));
                backup = Some(backup_path(&entry.path)?);
                self.write(id, entry, clean.content(id), local_hash, backup.clone());
            }
        }
        self.resolved(&entry.path, choice, false, backup);
        Ok(())
    }

    fn resolved(
        &mut self,
        path: &HomePath,
        choice: Choice,
        removed: bool,
        backup: Option<HomePath>,
    ) {
        self.plan.resolved.push(Resolved {
            path: path.clone(),
            choice,
            removed,
            backup,
        });
    }

    fn record(&mut self, id: EntryId, entry: &Entry, hash: ContentHash) {
        self.to_record.push((id, entry.path.clone(), hash));
    }

    fn write(
        &mut self,
        id: EntryId,
        entry: &Entry,
        bytes: &[u8],
        judged_hash: Option<ContentHash>,
        backup: Option<HomePath>,
    ) {
        self.plan.receive.push(entry.path.clone());
        self.to_write.push(HomeWrite {
            id,
            path: entry.path.clone(),
            permissions: entry.permissions,
            bytes: bytes.to_vec(),
            judged_hash,
            backup,
        });
    }

    fn send(&mut self, id: EntryId, entry: &'a Entry, bytes: &'a [u8], with_entry: bool) {
        self.plan.send.push(entry.path.clone());
        self.to_send.push(HomeSend {
            id,
            entry,
            bytes,
            with_entry,
        });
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
        if send.with_entry {
            repo_write.write_entry(send.id, send.entry)?;
        }
        let stored = encode_store(send.id, send.entry, keys, send.bytes)?;
        repo_write.write_store(send.id, &stored)?;
        state.record(send.id, &send.entry.path, ContentHash::of(send.bytes));
    }
    let paths: Vec<&HomePath> = sends.iter().map(|send| &send.entry.path).collect();
    repo_write.commit(&update_subject(&paths), state).map(drop)
}

/// Merges the upstream unless `HEAD` already contains it, keeping the version `choices` names of
/// each entry both sides changed differently, then checks that the merge gave the expected entries
/// and sealed key; when it did not, or the check failed, `HEAD` goes back to the commit before the
/// merge. `false` when files that are not entries conflict; the merge is aborted then.
fn merge_upstream(
    ctx: &Ctx,
    git: &Git,
    sides: &Sides,
    choices: &BTreeMap<EntryId, Choice>,
) -> Result<bool> {
    let Some(upstream) = &sides.upstream else {
        return Ok(true);
    };
    let head_before_merge = git.head()?.ok_or(Error::NotADataRepo)?;
    if git.is_ancestor(upstream, &head_before_merge)? {
        return Ok(true);
    }
    let ours = detect::entry_tree(git, &head_before_merge)?;
    let prediction = detect::predict_merge(&sides.merge_base_tree, &ours, &sides.upstream_tree);
    let expected = detect::resolve(&prediction, &ours, &sides.upstream_tree, choices)
        .ok_or(Error::UnexpectedMerge)?;
    let message = commit_message(&merge_subject(&git.branch()?), ctx.machine_name());
    if git.is_ancestor(&head_before_merge, upstream)? {
        if git.merge(upstream, &message)? == MergeOutcome::Conflicted {
            git.merge_abort()?;
            return Ok(false);
        }
    } else {
        let session = MergeSession::start(ctx, upstream)?;
        for id in &prediction.conflict_ids {
            let (tree, commit) = match choices[id] {
                Choice::Mine => (&ours, &head_before_merge),
                Choice::Theirs => (&sides.upstream_tree, upstream),
            };
            session.take(*id, tree.contains_key(id).then_some(commit))?;
        }
        if session.has_unmerged_paths()? {
            return Ok(false);
        }
        session.commit(&message)?;
    }
    match merged_as_expected(git, sides, &expected) {
        Ok(true) => Ok(true),
        verdict => {
            git.reset_keep(&head_before_merge)?;
            verdict?;
            Err(Error::UnexpectedMerge)
        }
    }
}

/// Whether `HEAD` has the `expected` entries and the sealed key predicted for the merge.
fn merged_as_expected(git: &Git, sides: &Sides, expected: &EntryTree) -> Result<bool> {
    let merged_head = git.head()?.ok_or(Error::NotADataRepo)?;
    Ok(detect::entry_tree(git, &merged_head)? == *expected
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

/// Whether `HEAD`, the upstream and the state's base are the same commit, and the state records,
/// for exactly the entries of `clean`, the paths they have and the content their home files have.
fn is_up_to_date(sides: &Sides, state: &State, clean: &Part) -> bool {
    let head = Some(&sides.head_at_start);
    sides.upstream.as_ref() == head
        && state.base_commit.as_ref() == head
        && state.recorded.keys().eq(clean.entries.keys())
        && clean.entries.iter().all(|(id, entry)| {
            let local = clean.home_file(*id).map(|f| ContentHash::of(&f.bytes));
            local.is_some() && local == detect::recorded_hash(state, *id, entry)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::SecretString;
    use crate::crypto::kdf::test_kdf;
    use crate::git::Divergence;

    #[test]
    fn a_plan_is_empty_only_in_step_with_the_remote() {
        let with = |ahead, behind| SyncPlan {
            divergence: Some(Divergence { ahead, behind }),
            ..SyncPlan::default()
        };
        assert!(with(0, 0).is_empty());
        assert!(!with(1, 0).is_empty());
        assert!(!with(0, 1).is_empty());
        assert!(!SyncPlan::default().is_empty(), "no remote commits");
    }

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

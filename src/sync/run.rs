//! The sync: fetch, check the remote, judge every entry and ask about conflicts, then commit,
//! merge, write and push.

mod exposure;

use std::collections::BTreeMap;
use std::path::Path;

use crate::crypto::sealed::SealedKey;
use crate::crypto::{ContentHash, StoreKeys};
use crate::data::codec;
use crate::data::entry::{Entry, EntryId};
use crate::fs::home::{
    HomeFile, HomePath, backup_path, check_backup_target, check_write_target,
    read_home_file_if_present,
};
use crate::git::{CommitId, Divergence, Git, MergeOutcome};
use crate::state::State;
use crate::sync::apply::{self, HashRecord, HomeActions, HomeWrite};
use crate::sync::commit::{
    RepoWrite, StartingHead, commit_message, encode_store, merge_subject, update_subject,
};
use crate::sync::detect::{self, Decision};
use crate::sync::layout::{self, EntryTree};
use crate::sync::merge::MergeSession;
use crate::sync::{
    Choice, Conflict, ConflictKind, Ctx, NO_SEALED_KEY, Prompts, Resolved, Session, SyncOutcome,
    SyncPlan, Version,
};
use crate::{Error, Result, Source};

/// Syncs the data repository with `origin`, and the home files with the data repository.
///
/// Every entry is judged, and the version to keep of every conflicting entry is asked for, before
/// anything changes; cancelling any question changes nothing. A backup of a home file whose path
/// is the path of a synced entry is refused before anything changes. Nothing is asked when already
/// up to date. Confirmation is asked when there is anything to send, receive, forget or resolve,
/// when the merge weakens the encryption of an entry, when it pushes or pulls a commit, or when
/// the remote branch has no commits. The plan to confirm also names the home files to send that
/// leave secrets readable on the remote that `HEAD` did not ([`exposure::exposed`]); a store at
/// `HEAD` read for that comparison that does not decode stops the sync. When every home file is
/// applied without error, [`State::base_commit`] moves to `HEAD`. A home file to send that its
/// entry's encryption cannot encode is refused as soon as the send is decided, before any later
/// question. The home files to send are encoded before the confirmation, and refused there
/// when an entry file or a store would be too large, or the commit of the sends or the merge would
/// pass the limits on entries and stores. Until the last question is answered, only undoing a
/// merge an earlier run left unfinished and fetching change the data repository; then
/// [`StartingHead::clean`] refuses a git operation started meanwhile and, with
/// [`Error::HeadMoved`], a `HEAD` moved meanwhile, before anything else changes.
pub fn run_sync(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
) -> Result<SyncOutcome> {
    let start = StartingHead::read(ctx)?;
    let git = ctx.git();
    git.fetch()?;
    let sides = Sides::read(git, start.commit().ok_or(Error::NotADataRepo)?)?;

    let home = &ctx.env().home;
    let data_repo = &ctx.paths().data_repo;
    let mut predicted = Part::read(git, sides.predicted_tree.clone(), home, data_repo)?;
    detect::check_duplicates(predicted.pairs())?;
    let conflicting = |tree| detect::subtree(tree, &sides.conflict_ids);
    let mut at_head = Part::read(git, conflicting(&sides.head_tree), home, data_repo)?;
    let mut at_upstream = Part::read(git, conflicting(&sides.upstream_tree), home, data_repo)?;
    let mut state = State::load(&ctx.paths().state)?;
    if is_up_to_date(&sides, &state, &predicted) {
        start.clean(ctx)?;
        save_last_sync(ctx, &mut state)?;
        return Ok(SyncOutcome::UpToDate);
    }

    let keys = match &sides.sealed_key {
        Some(sealed_key) if !predicted.entries.is_empty() || !sides.conflict_ids.is_empty() => {
            let Some(keys) = session.unlock(sealed_key, prompts)? else {
                return Ok(SyncOutcome::Cancelled);
            };
            Some(keys)
        }
        _ => None,
    };
    if let Some(keys) = keys {
        for part in [&mut predicted, &mut at_head, &mut at_upstream] {
            part.decode(git, keys)?;
        }
    }
    let mut actions = Actions::collect(&sides, &predicted, &state)?;
    mark_edited_forgets(&mut actions, &predicted, &state, home, data_repo);
    let answered = ask_conflicts(
        &mut actions,
        prompts,
        &sides,
        &predicted,
        &at_head,
        &at_upstream,
        &state,
    )?;
    if !answered {
        return Ok(SyncOutcome::Cancelled);
    }
    let kept = kept_entries(&actions, &sides, &predicted, &at_head, &at_upstream);
    check_targets(&actions, &kept, home, data_repo)?;
    let stores = match keys {
        Some(keys) => encode_sends(keys, &actions.to_send)?,
        None => Vec::new(),
    };
    check_send_limits(&sides, &actions, &stores)?;
    if let Some(upstream) = &sides.upstream {
        let sends = !actions.to_send.is_empty();
        actions.plan.divergence = Some(planned_divergence(git.divergence(upstream)?, sends));
    }
    let head_entries = detect::read_entries(git, &sides.head_tree)?;
    actions.plan.weakened = exposure::weakened(&head_entries, &kept);
    actions.plan.exposed = match keys {
        Some(keys) => exposure::exposed(
            git,
            &sides.head_tree,
            &head_entries,
            &kept,
            &actions.to_send,
            keys,
        )?,
        None => Vec::new(),
    };
    if actions.plan.needs_confirmation() && !prompts.confirm(&actions.plan) {
        return Ok(SyncOutcome::Cancelled);
    }

    if actions.to_send.is_empty() {
        start.clean(ctx)?;
    } else {
        let repo_write = RepoWrite::begin(ctx, &start)?;
        commit_sends(repo_write, &actions.to_send, &stores, &mut state)?;
    }
    if !merge_upstream(ctx, git, &sides, &actions.choices)? {
        return Ok(SyncOutcome::NonEntryConflict);
    }
    apply::apply_actions(ctx, &mut state, &actions.home)?;
    let synced_head = git.head()?;
    state.base_commit.clone_from(&synced_head);
    state.save(&ctx.paths().state)?;
    if sides.upstream != synced_head {
        git.push()?;
    }
    save_last_sync(ctx, &mut state)?;
    Ok(SyncOutcome::Synced(actions.plan))
}

/// Asks which version to keep of every conflict, in the order of their paths, and records each
/// choice in `actions`; false when a question is cancelled. Every entry of the parts must be
/// decoded.
fn ask_conflicts<'a>(
    actions: &mut Actions<'a>,
    prompts: &mut dyn Prompts,
    sides: &Sides,
    predicted: &'a Part,
    at_head: &'a Part,
    at_upstream: &'a Part,
    state: &State,
) -> Result<bool> {
    for (id, kind) in questions(sides, predicted, at_head, at_upstream, actions) {
        let conflict = match kind {
            ConflictKind::Repository => repository_conflict(id, at_head, at_upstream),
            ConflictKind::Home => home_conflict(id, predicted),
        };
        let Some(choice) = prompts.choose(&conflict) else {
            return Ok(false);
        };
        match kind {
            ConflictKind::Repository => {
                actions.keep_repository(id, choice, at_head, at_upstream, state)?;
            }
            ConflictKind::Home => actions.keep_home(id, choice, sides, predicted)?,
        }
    }
    Ok(true)
}

/// Refuses duplicate synced entries, backups at synced paths, and write or backup targets that
/// may not be written. `kept` are the entries the merge keeps, as [`kept_entries`] gives them.
fn check_targets(
    actions: &Actions<'_>,
    kept: &BTreeMap<EntryId, &Part>,
    home: &Path,
    data_repo: &Path,
) -> Result<()> {
    let synced: Vec<_> = kept
        .iter()
        .map(|(id, part)| (&part.entries[id], part.home_file(*id)))
        .collect();
    detect::check_duplicates(synced.iter().copied())?;
    detect::check_backup_paths(
        synced.iter().map(|(entry, _)| &entry.path),
        actions
            .home
            .write
            .iter()
            .filter_map(|write| write.backup.as_ref()),
    )?;
    for write in &actions.home.write {
        check_write_target(&write.path, home, data_repo)?;
        if let Some(backup) = &write.backup {
            check_backup_target(backup, home, data_repo)?;
        }
    }
    Ok(())
}

/// Every entry the merge keeps, with the part that holds it: the predicted entries, and the
/// chosen side of each repository conflict that keeps the entry. Every repository conflict must
/// already have its choice in `actions`.
fn kept_entries<'p>(
    actions: &Actions<'_>,
    sides: &Sides,
    predicted: &'p Part,
    at_head: &'p Part,
    at_upstream: &'p Part,
) -> BTreeMap<EntryId, &'p Part> {
    let conflicts = sides.conflict_ids.iter().filter_map(|id| {
        let part = actions.choices.get(id)?.pick(at_head, at_upstream);
        part.entries.contains_key(id).then_some((*id, part))
    });
    predicted
        .entries
        .keys()
        .map(|id| (*id, predicted))
        .chain(conflicts)
        .collect()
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
    /// The entries the merge gives, without `conflict_ids`.
    predicted_tree: EntryTree,
    /// Entries both sides changed differently.
    conflict_ids: Vec<EntryId>,
}

impl Sides {
    /// Reads the sides of `head`, the commit of `HEAD` when the sync started.
    /// `HEAD` and the upstream go through [`layout::read_commit`] and [`layout::read_upstream`],
    /// the merge base through [`layout::read_merge_base`]. The upstream must keep the merge base's
    /// sealed key. The predicted merge must stay within the limits on entries and stores whichever
    /// side each conflict keeps.
    fn read(git: &Git, head: &CommitId) -> Result<Self> {
        let upstream = git.upstream_head()?;
        let head_view = layout::read_commit(git, head)?;
        let head_tree = head_view.tree;
        let (sealed_key, merge_base_tree, upstream_tree) = match &upstream {
            Some(upstream) => {
                let upstream_view = layout::read_upstream(git, upstream)?;
                let merge_base = git
                    .merge_base(head, upstream)?
                    .ok_or(Error::UnrelatedHistories)?;
                let merge_base_view = layout::read_merge_base(git, &merge_base)?;
                check_remote_key(
                    merge_base_view.sealed_key.as_ref(),
                    upstream_view.sealed_key.as_ref(),
                )?;
                (
                    merge_sealed_keys(
                        merge_base_view.sealed_key.as_ref(),
                        head_view.sealed_key,
                        upstream_view.sealed_key,
                    )?,
                    merge_base_view.tree,
                    upstream_view.tree,
                )
            }
            None => (head_view.sealed_key, head_tree.clone(), head_tree.clone()),
        };
        let prediction = detect::predict_merge(&merge_base_tree, &head_tree, &upstream_tree);
        let conflict_sizes = prediction.conflict_ids.iter().map(|id| {
            let size = |tree: &EntryTree| tree.get(id).map_or(0, |blobs| blobs.store_size);
            size(&head_tree).max(size(&upstream_tree))
        });
        layout::check_entry_count(
            prediction.tree.len() + prediction.conflict_ids.len(),
            Source::Change,
        )?;
        layout::check_store_total(
            prediction
                .tree
                .values()
                .map(|blobs| blobs.store_size)
                .chain(conflict_sizes),
            Source::Change,
        )?;
        let has_entries = !(prediction.tree.is_empty() && prediction.conflict_ids.is_empty());
        if has_entries && sealed_key.is_none() {
            return Err(Error::InvalidManifest(NO_SEALED_KEY));
        }
        Ok(Self {
            head_at_start: head.clone(),
            upstream,
            sealed_key,
            merge_base_tree,
            head_tree,
            upstream_tree,
            predicted_tree: prediction.tree,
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
    predicted: &Part,
    at_head: &Part,
    at_upstream: &Part,
    actions: &Actions<'_>,
) -> Vec<(EntryId, ConflictKind)> {
    let repository = sides.conflict_ids.iter().map(|id| {
        let entry = at_head
            .entries
            .get(id)
            .or_else(|| at_upstream.entries.get(id));
        let path = &entry.expect("a conflict has a side").path;
        (path, *id, ConflictKind::Repository)
    });
    let home = actions
        .home_conflicts
        .iter()
        .map(|id| (&predicted.entries[id].path, *id, ConflictKind::Home));
    let mut questions: Vec<_> = repository.chain(home).collect();
    questions.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    questions
        .into_iter()
        .map(|(_, id, kind)| (id, kind))
        .collect()
}

/// This machine's version, the home file or else the committed content, and the remote's.
fn repository_conflict(id: EntryId, at_head: &Part, at_upstream: &Part) -> Conflict {
    let mine = at_head.entries.get(&id).map(|entry| Version {
        entry: entry.clone(),
        bytes: at_head
            .home_file(id)
            .map_or_else(|| at_head.content(id), |file| &file.bytes)
            .to_vec(),
    });
    let theirs = at_upstream.entries.get(&id).map(|entry| Version {
        entry: entry.clone(),
        bytes: at_upstream.content(id).to_vec(),
    });
    Conflict {
        kind: ConflictKind::Repository,
        mine,
        theirs,
    }
}

/// The home file against the predicted content, both under the predicted entry.
fn home_conflict(id: EntryId, predicted: &Part) -> Conflict {
    let entry = &predicted.entries[&id];
    let file = predicted
        .home_file(id)
        .expect("a home conflict has a home file");
    let version = |bytes: &[u8]| Version {
        entry: entry.clone(),
        bytes: bytes.to_vec(),
    };
    Conflict {
        kind: ConflictKind::Home,
        mine: Some(version(&file.bytes)),
        theirs: Some(version(predicted.content(id))),
    }
}

/// A home file to commit.
struct HomeSend<'a> {
    id: EntryId,
    entry: &'a Entry,
    bytes: &'a [u8],
    /// Whether to commit the entry file too, because `HEAD` has another one.
    with_entry_file: bool,
}

/// What to do with every entry.
#[derive(Default)]
struct Actions<'a> {
    plan: SyncPlan,
    to_send: Vec<HomeSend<'a>>,
    home: HomeActions,
    /// Predicted entries whose home file differs from the predicted content and is not known to be
    /// unchanged since the last sync.
    home_conflicts: Vec<EntryId>,
    /// The version kept of each repository conflict, and of each home conflict kept as this
    /// machine's, because sending its home file can make the entry conflict in the merge.
    /// [`merge_upstream`] returns [`Error::UnexpectedMerge`] when an entry that conflicts in the
    /// merge has no choice here.
    choices: BTreeMap<EntryId, Choice>,
}

impl<'a> Actions<'a> {
    /// Judges every entry of the predicted merge, which `predicted` holds decoded, and forgets the
    /// recorded entries the merge removes without a conflict.
    fn collect(sides: &Sides, predicted: &'a Part, state: &State) -> Result<Self> {
        let mut actions = Self::default();
        for (id, entry) in &predicted.entries {
            let content = predicted.content(*id);
            let local = predicted.home_file(*id);
            let predicted_hash = ContentHash::of(content);
            let local_hash = local.map(|file| ContentHash::of(&file.bytes));
            let recorded_hash = detect::recorded_hash(state, *id, entry);
            let upstream_changed = sides.upstream_tree.get(id) != sides.merge_base_tree.get(id);
            match detect::judge(local_hash, recorded_hash, predicted_hash, upstream_changed) {
                Decision::RecordHash => actions.record(*id, entry, predicted_hash),
                Decision::WriteHome => actions.write(*id, entry, content, local_hash, None),
                Decision::Send => {
                    let file = local.expect("a missing home file is written, not sent");
                    actions.send(*id, entry, &file.bytes, false)?;
                }
                Decision::Conflict => actions.home_conflicts.push(*id),
            }
        }
        for (id, recorded) in &state.recorded {
            if !predicted.entries.contains_key(id) && !sides.conflict_ids.contains(id) {
                actions.home.forget.push(*id);
                actions.plan.forget.push(recorded.path.clone());
            }
        }
        Ok(actions)
    }

    /// Keeps `choice` of an entry both sides committed differently: forgets it when that side
    /// removed it, else makes the home file that side's content, or sends the home file when
    /// keeping this machine's version. The home file is backed up when the remote's content
    /// replaces something not committed on this machine.
    fn keep_repository(
        &mut self,
        id: EntryId,
        choice: Choice,
        at_head: &'a Part,
        at_upstream: &'a Part,
        state: &State,
    ) -> Result<()> {
        self.choices.insert(id, choice);
        let (kept, other) = choice.pick((at_head, at_upstream), (at_upstream, at_head));
        let Some(entry) = kept.entries.get(&id) else {
            let mut path = &other.entries[&id].path;
            if let Some(recorded) = state.recorded.get(&id) {
                self.home.forget.push(id);
                self.plan.forget.push(recorded.path.clone());
                path = &recorded.path;
            }
            self.push_resolved(path, ConflictKind::Repository, choice, true, None);
            return Ok(());
        };
        let content = kept.content(id);
        let mut backup = None;
        match kept.home_file(id) {
            None => self.write(id, entry, content, None, None),
            Some(file) if file.bytes == content => {
                self.record(id, entry, ContentHash::of(content));
            }
            Some(file) if choice == Choice::Mine => self.send(id, entry, &file.bytes, false)?,
            Some(file) => {
                let committed_at_head =
                    at_head.entries.contains_key(&id) && at_head.content(id) == file.bytes;
                backup = (!committed_at_head)
                    .then(|| backup_path(&entry.path))
                    .transpose()?;
                let local_hash = Some(ContentHash::of(&file.bytes));
                self.write(id, entry, content, local_hash, backup.clone());
            }
        }
        self.push_resolved(&entry.path, ConflictKind::Repository, choice, false, backup);
        Ok(())
    }

    /// Keeps `choice` of a predicted entry whose home file conflicts: sends the home file, or
    /// writes the predicted content after backing the home file up.
    fn keep_home(
        &mut self,
        id: EntryId,
        choice: Choice,
        sides: &Sides,
        predicted: &'a Part,
    ) -> Result<()> {
        let entry = &predicted.entries[&id];
        let file = predicted
            .home_file(id)
            .expect("a home conflict has a home file");
        let mut backup = None;
        match choice {
            Choice::Mine => {
                self.choices.insert(id, choice);
                let blob = |tree: &EntryTree| tree.get(&id).map(|blobs| blobs.entry_blob.clone());
                let with_entry_file = blob(&sides.head_tree) != blob(&sides.predicted_tree);
                self.send(id, entry, &file.bytes, with_entry_file)?;
            }
            Choice::Theirs => {
                let local_hash = Some(ContentHash::of(&file.bytes));
                backup = Some(backup_path(&entry.path)?);
                self.write(id, entry, predicted.content(id), local_hash, backup.clone());
            }
        }
        self.push_resolved(&entry.path, ConflictKind::Home, choice, false, backup);
        Ok(())
    }

    fn push_resolved(
        &mut self,
        path: &HomePath,
        kind: ConflictKind,
        choice: Choice,
        removed: bool,
        backup: Option<HomePath>,
    ) {
        self.plan.resolved.push(Resolved {
            path: path.clone(),
            kind,
            choice,
            removed,
            backup,
        });
    }

    fn record(&mut self, id: EntryId, entry: &Entry, hash: ContentHash) {
        self.home.record.push(HashRecord {
            id,
            path: entry.path.clone(),
            hash,
        });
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
        self.home.write.push(HomeWrite {
            id,
            path: entry.path.clone(),
            permissions: entry.permissions,
            bytes: bytes.to_vec(),
            judged_hash,
            backup,
        });
    }

    /// Fails with what [`codec::check_encodable`] returns when `entry` cannot encode `bytes`.
    fn send(
        &mut self,
        id: EntryId,
        entry: &'a Entry,
        bytes: &'a [u8],
        with_entry_file: bool,
    ) -> Result<()> {
        codec::check_encodable(entry, bytes)?;
        self.plan.send.push(entry.path.clone());
        self.to_send.push(HomeSend {
            id,
            entry,
            bytes,
            with_entry_file,
        });
        Ok(())
    }
}

/// Adds to [`SyncPlan::forget_edited`] the path of each entry in `actions.home.forget` whose home
/// file, under `home`, differs from the content `state` records, unless an entry of `predicted`
/// has the same path ignoring ASCII case. Call it before any conflict is asked about, while
/// `actions.home.forget` holds only the entries forgotten without a question.
fn mark_edited_forgets(
    actions: &mut Actions<'_>,
    predicted: &Part,
    state: &State,
    home: &Path,
    data_repo: &Path,
) {
    for id in &actions.home.forget {
        let recorded = &state.recorded[id];
        let path = &recorded.path;
        let synced = |entry: &Entry| entry.path.folded() == path.folded();
        if predicted.entries.values().any(synced) {
            continue;
        }
        // A home file that cannot be read stays unmarked.
        if let Ok(Some(file)) = read_home_file_if_present(path, home, data_repo)
            && ContentHash::of(&file.bytes) != recorded.hash
        {
            actions.plan.forget_edited.insert(path.clone());
        }
    }
}

/// The commits the sync pushes and pulls, from `current`, `HEAD...<upstream>` before anything is
/// committed, and whether it commits home files to send. Sending makes one commit, and a merge
/// commit follows when both sides then have commits the other lacks; otherwise [`merge_upstream`]
/// fast-forwards or does nothing.
fn planned_divergence(current: Divergence, sends: bool) -> Divergence {
    let ahead = current.ahead + u32::from(sends);
    let merge = u32::from(ahead > 0 && current.behind > 0);
    Divergence {
        ahead: ahead + merge,
        behind: current.behind,
    }
}

/// The stores of `sends`, in their order, encoded with `keys`.
fn encode_sends(keys: &StoreKeys, sends: &[HomeSend<'_>]) -> Result<Vec<Vec<u8>>> {
    sends
        .iter()
        .map(|send| encode_store(send.id, send.entry, keys, send.bytes))
        .collect()
}

/// Refuses sending `actions.to_send` with `stores`, in the same order, when an entry file it
/// writes or one of `stores` would be too large, when the commit of the sends on `HEAD` would have
/// too many entries, or when its stores, or those of the merge that keeps the choices of
/// `actions`, would add up to more than the limit.
fn check_send_limits(sides: &Sides, actions: &Actions<'_>, stores: &[Vec<u8>]) -> Result<()> {
    for (send, stored) in actions.to_send.iter().zip(stores) {
        if send.with_entry_file {
            layout::check_entry_file(send.entry)?;
        }
        layout::check_encoded(send.entry, stored)?;
    }
    let mut at_head = layout::store_sizes(&sides.head_tree);
    let mut merged = layout::store_sizes(&sides.predicted_tree);
    for (id, choice) in &actions.choices {
        let side = choice.pick(&sides.head_tree, &sides.upstream_tree);
        if let Some(blobs) = side.get(id).filter(|_| sides.conflict_ids.contains(id)) {
            merged.insert(*id, blobs.store_size);
        }
    }
    for (send, stored) in actions.to_send.iter().zip(stores) {
        at_head.insert(send.id, layout::byte_size(stored));
        merged.insert(send.id, layout::byte_size(stored));
    }
    layout::check_entry_count(at_head.len(), Source::Change)?;
    layout::check_store_total(at_head.into_values(), Source::Change)?;
    layout::check_store_total(merged.into_values(), Source::Change)
}

/// Commits `sends` with their `stores`, in the same order, with `repo_write`, recording them in
/// `state`.
fn commit_sends(
    mut repo_write: RepoWrite<'_>,
    sends: &[HomeSend<'_>],
    stores: &[Vec<u8>],
    state: &mut State,
) -> Result<()> {
    for (send, stored) in sends.iter().zip(stores) {
        if send.with_entry_file {
            repo_write.write_entry_file(send.id, send.entry)?;
        }
        repo_write.write_store_file(send.id, stored)?;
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
    let tree_before_merge = layout::read_commit(git, &head_before_merge)?.tree;
    let prediction = detect::predict_merge(
        &sides.merge_base_tree,
        &tree_before_merge,
        &sides.upstream_tree,
    );
    let expected = detect::expected_tree(
        &prediction,
        &tree_before_merge,
        &sides.upstream_tree,
        choices,
    )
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
            let (tree, commit) = choices[id].pick(
                (&tree_before_merge, &head_before_merge),
                (&sides.upstream_tree, upstream),
            );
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

/// Whether `HEAD`, once [`layout::read_merged`] has checked it, has the `expected` entries and the
/// sealed key predicted for the merge.
fn merged_as_expected(git: &Git, sides: &Sides, expected: &EntryTree) -> Result<bool> {
    let merged_head = git.head()?.ok_or(Error::NotADataRepo)?;
    let merged = layout::read_merged(git, &merged_head)?;
    Ok(merged.tree == *expected && merged.sealed_key == sides.sealed_key)
}

/// Saves `state` with the time of this sync as `last_sync`.
fn save_last_sync(ctx: &Ctx, state: &mut State) -> Result<()> {
    state.set_last_sync(ctx.env().now());
    state.save(&ctx.paths().state)
}

/// [`Error::RemoteKeyChanged`] when the merge base has a sealed key and the upstream's is not the
/// same, whole key.
fn check_remote_key(merge_base: Option<&SealedKey>, upstream: Option<&SealedKey>) -> Result<()> {
    match merge_base {
        Some(key) if upstream != Some(key) => Err(Error::RemoteKeyChanged),
        _ => Ok(()),
    }
}

/// The sealed key a merge gives, from the keys at the merge base, at `HEAD` and at the upstream.
/// [`Error::SealedKeyConflict`] when both sides changed it differently.
fn merge_sealed_keys(
    merge_base: Option<&SealedKey>,
    head: Option<SealedKey>,
    upstream: Option<SealedKey>,
) -> Result<Option<SealedKey>> {
    if head == upstream || merge_base == upstream.as_ref() {
        Ok(head)
    } else if merge_base == head.as_ref() {
        Ok(upstream)
    } else {
        Err(Error::SealedKeyConflict)
    }
}

/// Whether `HEAD`, the upstream and the state's base are the same commit, and the state records,
/// for exactly the entries of `predicted`, the paths they have and the content their home files
/// have.
fn is_up_to_date(sides: &Sides, state: &State, predicted: &Part) -> bool {
    let head = Some(&sides.head_at_start);
    sides.upstream.as_ref() == head
        && state.base_commit.as_ref() == head
        && state.recorded.keys().eq(predicted.entries.keys())
        && predicted.entries.iter().all(|(id, entry)| {
            let local = predicted.home_file(*id).map(|f| ContentHash::of(&f.bytes));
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
    fn the_planned_commits_count_the_send_and_the_merge() {
        let commits = |ahead, behind| Divergence { ahead, behind };
        for (current, sends, planned) in [
            (commits(0, 0), false, commits(0, 0)),
            (commits(0, 0), true, commits(1, 0)),
            (commits(0, 2), false, commits(0, 2)),
            (commits(0, 1), true, commits(2, 1)),
            (commits(3, 0), false, commits(3, 0)),
            (commits(3, 0), true, commits(4, 0)),
            (commits(1, 2), false, commits(2, 2)),
            (commits(1, 2), true, commits(3, 2)),
        ] {
            assert_eq!(
                planned_divergence(current, sends),
                planned,
                "{current:?}, sends: {sends}"
            );
        }
    }

    #[test]
    fn sends_are_refused_when_head_or_the_merge_would_pass_the_store_limit() {
        use crate::data::MAX_STORE_BYTES;
        use crate::data::entry::Encryption;
        use crate::sync::layout::EntryBlobs;

        let id = |n: u8| -> EntryId { format!("{n:012x}").parse().unwrap() };
        let blobs = |store_size| EntryBlobs {
            entry_blob: "a".repeat(40).parse().unwrap(),
            store_blob: "b".repeat(40).parse().unwrap(),
            store_size,
        };
        let head_tree: EntryTree =
            [(id(1), blobs(10)), (id(2), blobs(MAX_STORE_BYTES - 20))].into();
        let mut predicted_tree = head_tree.clone();
        let sides = |predicted_tree: EntryTree| Sides {
            head_at_start: "c".repeat(40).parse().unwrap(),
            upstream: None,
            sealed_key: None,
            merge_base_tree: head_tree.clone(),
            head_tree: head_tree.clone(),
            upstream_tree: predicted_tree.clone(),
            predicted_tree,
            conflict_ids: Vec::new(),
        };
        let entry = Entry {
            path: "~/.a".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: Encryption::File,
        };
        let mut actions = Actions::default();
        actions.to_send.push(HomeSend {
            id: id(1),
            entry: &entry,
            bytes: b"",
            with_entry_file: false,
        });
        let send =
            |sides: &Sides, size: usize| check_send_limits(sides, &actions, &[vec![0; size]]);
        let too_large = |result| {
            matches!(
                result,
                Err(Error::StoreTooLarge {
                    from: Source::Change,
                    ..
                })
            )
        };

        let unchanged = sides(predicted_tree.clone());
        assert!(send(&unchanged, 20).is_ok());
        assert!(too_large(send(&unchanged, 21)));
        predicted_tree.insert(id(3), blobs(1));
        let with_upstream_entry = sides(predicted_tree);
        assert!(send(&with_upstream_entry, 19).is_ok());
        assert!(too_large(send(&with_upstream_entry, 20)));
        let without_the_large_entry = sides([(id(1), blobs(10))].into());
        assert!(too_large(send(&without_the_large_entry, 21)));

        let conflicting = Sides {
            upstream_tree: [(id(3), blobs(5))].into(),
            conflict_ids: vec![id(3)],
            ..sides(head_tree.clone())
        };
        for (choice, largest) in [(Choice::Theirs, 15), (Choice::Mine, 20)] {
            let mut actions = Actions::default();
            actions.choices.insert(id(3), choice);
            actions.to_send.push(HomeSend {
                id: id(1),
                entry: &entry,
                bytes: b"",
                with_entry_file: false,
            });
            let send = |size: usize| check_send_limits(&conflicting, &actions, &[vec![0; size]]);
            assert!(send(largest).is_ok(), "{choice:?}");
            assert!(too_large(send(largest + 1)), "{choice:?}");
        }
    }

    #[test]
    fn a_send_that_writes_an_entry_file_too_large_is_refused() {
        use crate::data::entry::Encryption;
        use crate::data::syntax::{Secrets, Syntax};

        let id: EntryId = "000000000001".parse().unwrap();
        let names = (0..3000).map(|n| format!("A_RATHER_LONG_VARIABLE_NAME_{n:05}"));
        let secrets = Secrets::new(Syntax::Dotenv, names.collect()).unwrap();
        let entry = Entry {
            path: "~/.env".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: Encryption::Values(secrets),
        };
        let sides = Sides {
            head_at_start: "c".repeat(40).parse().unwrap(),
            upstream: None,
            sealed_key: None,
            merge_base_tree: EntryTree::new(),
            head_tree: EntryTree::new(),
            upstream_tree: EntryTree::new(),
            predicted_tree: EntryTree::new(),
            conflict_ids: Vec::new(),
        };
        for with_entry_file in [false, true] {
            let mut actions = Actions::default();
            actions.to_send.push(HomeSend {
                id,
                entry: &entry,
                bytes: b"",
                with_entry_file,
            });
            let result = check_send_limits(&sides, &actions, &[vec![0; 10]]);
            let refused = matches!(result, Err(Error::EntryFileTooLarge { .. }));
            assert_eq!(refused, with_entry_file, "{result:?}");
            assert!(refused || result.is_ok(), "{result:?}");
        }
    }

    #[test]
    fn sealed_keys_merge_three_ways() {
        let (a, b) = (Some(key()), Some(key()));
        for (merge_base, head, upstream, expected) in [
            (None, None, None, None),
            (None, a.clone(), None, a.clone()),
            (None, None, a.clone(), a.clone()),
            (None, a.clone(), a.clone(), a.clone()),
            (a.clone(), None, a.clone(), None),
            (a.clone(), b.clone(), a.clone(), b.clone()),
        ] {
            assert_eq!(
                merge_sealed_keys(merge_base.as_ref(), head, upstream).unwrap(),
                expected
            );
        }
        assert!(matches!(
            merge_sealed_keys(None, a.clone(), b.clone()),
            Err(Error::SealedKeyConflict)
        ));
    }

    #[test]
    fn the_remote_keeps_the_sealed_key_of_the_merge_base() {
        let (a, b) = (key(), key());
        let data_key = crate::crypto::DataKey::from_bytes([7; 32]);
        let passphrase = SecretString::from("p");
        let resealed = SealedKey::seal(a.key_id(), &data_key, &passphrase, test_kdf()).unwrap();
        for (merge_base, upstream) in [(None, None), (None, Some(&a)), (Some(&a), Some(&a))] {
            check_remote_key(merge_base, upstream).unwrap();
        }
        for upstream in [Some(&b), None, Some(&resealed)] {
            assert!(matches!(
                check_remote_key(Some(&a), upstream),
                Err(Error::RemoteKeyChanged)
            ));
        }
    }
}

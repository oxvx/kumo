//! What a sync will do, worked out from git objects and home files before anything changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::crypto::{ContentHash, StoreKeys};
use crate::data::codec;
use crate::data::entry::{Entry, EntryId, id_from_file_name};
use crate::data::{ENTRIES_DIR, STORE_DIR};
use crate::fs::home::{HomeFile, HomePath, read_home_file_if_present};
use crate::git::{CommitId, Git, ItemKind, ObjectId, TreeItem};
use crate::state::State;
use crate::sync::Choice;
use crate::{Error, Result};

/// The blobs of one entry's two files: `entries/<id>.toml` and `store/<id>`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct EntryBlobs {
    pub entry_blob: ObjectId,
    pub store_blob: ObjectId,
}

/// The entries of one commit, as blob ids.
pub(crate) type EntryTree = BTreeMap<EntryId, EntryBlobs>;

/// Lists the entries of `commit`. `entries/` and `store/` are each a directory or absent. Every item
/// in them must be a blob (a file or a symlink) named for an id, and each id must have both.
pub(crate) fn entry_tree(git: &Git, commit: &CommitId) -> Result<EntryTree> {
    let mut entry_blobs = BTreeMap::new();
    let entry_items = dir_items(
        git,
        commit,
        ENTRIES_DIR,
        "entries/ is a file, a symlink or a submodule",
    )?;
    for item in entry_items {
        if item.mode.kind() != ItemKind::Blob {
            return Err(Error::InvalidRepoLayout(
                "an item in entries/ is a directory or a submodule",
            ));
        }
        entry_blobs.insert(id_from_file_name(&item.name)?, item.object);
    }
    let mut store_blobs = BTreeMap::new();
    let store_items = dir_items(
        git,
        commit,
        STORE_DIR,
        "store/ is a file, a symlink or a submodule",
    )?;
    for item in store_items {
        if item.mode.kind() != ItemKind::Blob {
            return Err(Error::InvalidRepoLayout(
                "an item in store/ is a directory or a submodule",
            ));
        }
        let id = item
            .name
            .parse::<EntryId>()
            .map_err(|_| Error::InvalidEntryFileName(item.name.clone()))?;
        store_blobs.insert(id, item.object);
    }
    if !entry_blobs.keys().eq(store_blobs.keys()) {
        return Err(Error::InvalidRepoLayout(
            "entries/ and store/ do not name the same ids",
        ));
    }
    Ok(entry_blobs
        .into_iter()
        .zip(store_blobs.into_values())
        .map(|((id, entry_blob), store_blob)| {
            let blobs = EntryBlobs {
                entry_blob,
                store_blob,
            };
            (id, blobs)
        })
        .collect())
}

/// The items directly inside directory `dir` of `commit`; empty when `dir` is absent.
/// [`Error::InvalidRepoLayout`] with `not_a_dir` when `dir` is there but not a directory.
fn dir_items(
    git: &Git,
    commit: &CommitId,
    dir: &str,
    not_a_dir: &'static str,
) -> Result<Vec<TreeItem>> {
    let items = git.list_dir(commit, dir)?;
    if items.is_empty()
        && let Some(item) = git.top_item(commit, dir)?
        && item.mode.kind() != ItemKind::Tree
    {
        return Err(Error::InvalidRepoLayout(not_a_dir));
    }
    Ok(items)
}

/// The result of [`predict_merge`].
#[derive(Debug)]
pub(crate) struct Prediction {
    /// The entries the merge gives, without those in `conflict_ids`.
    pub tree: EntryTree,
    /// Entries both sides changed differently.
    pub conflict_ids: Vec<EntryId>,
}

/// The entries a merge of `head` and `upstream` gives, worked out entry by entry against their
/// merge base, with an entry's two files taken together.
pub(crate) fn predict_merge(
    merge_base_tree: &EntryTree,
    head: &EntryTree,
    upstream: &EntryTree,
) -> Prediction {
    let ids: BTreeSet<EntryId> = merge_base_tree
        .keys()
        .chain(head.keys())
        .chain(upstream.keys())
        .copied()
        .collect();
    let mut tree = EntryTree::new();
    let mut conflict_ids = Vec::new();
    for id in ids {
        let (merge_base, at_head, at_upstream) =
            (merge_base_tree.get(&id), head.get(&id), upstream.get(&id));
        let result = if at_head == at_upstream || merge_base == at_upstream {
            at_head
        } else if merge_base == at_head {
            at_upstream
        } else {
            conflict_ids.push(id);
            continue;
        };
        if let Some(blobs) = result {
            tree.insert(id, blobs.clone());
        }
    }
    Prediction { tree, conflict_ids }
}

/// `prediction.tree` with, for each of its conflicts, the entry of the side `choices` keeps; nothing
/// for a side without the entry. `None` when a conflict has no choice.
pub(crate) fn expected_tree(
    prediction: &Prediction,
    head: &EntryTree,
    upstream: &EntryTree,
    choices: &BTreeMap<EntryId, Choice>,
) -> Option<EntryTree> {
    let mut tree = prediction.tree.clone();
    for id in &prediction.conflict_ids {
        let side = choices.get(id)?.pick(head, upstream);
        if let Some(blobs) = side.get(id) {
            tree.insert(*id, blobs.clone());
        }
    }
    Some(tree)
}

/// The entries of `tree` among `ids`.
pub(crate) fn subtree(tree: &EntryTree, ids: &[EntryId]) -> EntryTree {
    tree.iter()
        .filter(|(id, _)| ids.contains(id))
        .map(|(id, blobs)| (*id, blobs.clone()))
        .collect()
}

/// Reads and parses every entry of `tree`.
pub(crate) fn read_entries(git: &Git, tree: &EntryTree) -> Result<BTreeMap<EntryId, Entry>> {
    let blobs: Vec<ObjectId> = tree.values().map(|b| b.entry_blob.clone()).collect();
    let mut entries = BTreeMap::new();
    for (id, bytes) in tree.keys().zip(git.read_blobs(&blobs)?) {
        entries.insert(*id, Entry::from_toml(*id, &bytes)?);
    }
    Ok(entries)
}

/// Decodes every store of `tree`. `entries` must be the entries of `tree`.
pub(crate) fn decode_all(
    git: &Git,
    tree: &EntryTree,
    entries: &BTreeMap<EntryId, Entry>,
    keys: &StoreKeys,
) -> Result<BTreeMap<EntryId, Vec<u8>>> {
    let blobs: Vec<ObjectId> = tree.values().map(|b| b.store_blob.clone()).collect();
    let mut contents = BTreeMap::new();
    for ((id, entry), stored) in entries.iter().zip(git.read_blobs(&blobs)?) {
        contents.insert(*id, codec::decode(*id, entry, keys, &stored)?);
    }
    Ok(contents)
}

/// The home file of each entry; `None` for a missing file.
pub(crate) fn read_home_files(
    entries: &BTreeMap<EntryId, Entry>,
    home: &Path,
    data_repo: &Path,
) -> Result<BTreeMap<EntryId, Option<HomeFile>>> {
    entries
        .iter()
        .map(|(id, entry)| {
            Ok((
                *id,
                read_home_file_if_present(&entry.path, home, data_repo)?,
            ))
        })
        .collect()
}

/// Refuses two entries for one home file: paths that differ only in ASCII case, or existing files
/// that are the same file. Each entry comes with its home file, `None` when missing.
pub(crate) fn check_duplicates<'a>(
    entries: impl IntoIterator<Item = (&'a Entry, Option<&'a HomeFile>)>,
) -> Result<()> {
    let mut paths = HashSet::new();
    let mut files = Vec::new();
    for (entry, home_file) in entries {
        let same_path = !paths.insert(entry.path.folded());
        let file = home_file.map(|f| f.file_id);
        let same_file = file.is_some_and(|file| files.contains(&file));
        if same_path || same_file {
            return Err(Error::DuplicateEntry {
                path: entry.path.to_string(),
            });
        }
        files.extend(file);
    }
    Ok(())
}

/// Refuses a backup whose path is, ignoring ASCII case, the path of an entry in `synced`.
pub(crate) fn check_backup_paths<'a>(
    synced: impl IntoIterator<Item = &'a HomePath>,
    backups: impl IntoIterator<Item = &'a HomePath>,
) -> Result<()> {
    let synced: HashSet<String> = synced.into_iter().map(HomePath::folded).collect();
    match backups
        .into_iter()
        .find(|backup| synced.contains(&backup.folded()))
    {
        Some(backup) => Err(Error::BackupTracked {
            path: backup.to_string(),
        }),
        None => Ok(()),
    }
}

/// The hash recorded for entry `id`, which `entry` describes now. `None` when nothing is recorded,
/// or when it was recorded for another path.
pub(crate) fn recorded_hash(state: &State, id: EntryId, entry: &Entry) -> Option<ContentHash> {
    let recorded = state.recorded.get(&id)?;
    (recorded.path == entry.path).then_some(recorded.hash)
}

/// What to do with one entry that stays after the merge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Decision {
    /// The home file already has the predicted content.
    RecordHash,
    /// Write the predicted content to the home file.
    WriteHome,
    /// Commit the home file and push it.
    Send,
    /// The home file and the predicted content both changed.
    Conflict,
}

/// The rule for an entry from the hashes of its home file (`local`, `None` when missing), its
/// recorded content and its predicted content.
fn decide(
    local: Option<ContentHash>,
    recorded: Option<ContentHash>,
    predicted: ContentHash,
) -> Decision {
    match local {
        Some(l) if l == predicted => Decision::RecordHash,
        None => Decision::WriteHome,
        Some(l) if Some(l) == recorded => Decision::WriteHome,
        Some(_) if Some(predicted) == recorded => Decision::Send,
        Some(_) => Decision::Conflict,
    }
}

/// [`decide`], except that sending the home file is a conflict when the upstream changed the entry
/// since the merge base.
pub(crate) fn judge(
    local: Option<ContentHash>,
    recorded: Option<ContentHash>,
    predicted: ContentHash,
    upstream_changed: bool,
) -> Decision {
    match decide(local, recorded, predicted) {
        Decision::Send if upstream_changed => Decision::Conflict,
        decision => decision,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::entry::Encryption;
    use crate::fs::home::{FileId, HomePath};

    #[test]
    fn a_backup_at_a_synced_path_is_refused_ignoring_case() {
        let path = |p: &str| -> HomePath { p.parse().unwrap() };
        let synced = [path("~/.zshrc"), path("~/.zshrc.KUMO-MINE")];
        let refused = check_backup_paths(&synced, &[path("~/.zshrc.kumo-mine")]);
        assert!(
            matches!(&refused, Err(Error::BackupTracked { path }) if path == "~/.zshrc.kumo-mine"),
            "{refused:?}"
        );
        assert!(check_backup_paths(&synced[..1], &[path("~/.zshrc.kumo-mine")]).is_ok());
    }

    fn hash(byte: u8) -> ContentHash {
        ContentHash::of(&[byte])
    }

    fn object(c: char) -> ObjectId {
        c.to_string().repeat(40).parse().unwrap()
    }

    fn blobs(entry: char, store: char) -> EntryBlobs {
        EntryBlobs {
            entry_blob: object(entry),
            store_blob: object(store),
        }
    }

    fn id(n: u8) -> EntryId {
        format!("{n:012x}").parse().unwrap()
    }

    #[test]
    fn decision_table() {
        use Decision::*;
        let (local, recorded, predicted) = (hash(1), hash(2), hash(3));
        for (l, b, m, expected) in [
            (Some(predicted), Some(recorded), predicted, RecordHash),
            (Some(predicted), None, predicted, RecordHash),
            (None, Some(recorded), predicted, WriteHome),
            (None, None, predicted, WriteHome),
            (Some(recorded), Some(recorded), predicted, WriteHome),
            (Some(local), Some(recorded), recorded, Send),
            (Some(local), Some(recorded), predicted, Conflict),
            (Some(local), None, predicted, Conflict),
        ] {
            assert_eq!(decide(l, b, m), expected, "{l:?} {b:?} {m:?}");
        }
    }

    #[test]
    fn sending_needs_an_unchanged_upstream() {
        let (local, recorded) = (hash(1), hash(2));
        assert_eq!(
            judge(Some(local), Some(recorded), recorded, false),
            Decision::Send
        );
        assert_eq!(
            judge(Some(local), Some(recorded), recorded, true),
            Decision::Conflict
        );
        assert_eq!(
            judge(None, Some(recorded), recorded, true),
            Decision::WriteHome
        );
        assert_eq!(
            judge(Some(recorded), Some(recorded), recorded, true),
            Decision::RecordHash
        );
    }

    #[test]
    fn predicts_each_entry_three_ways() {
        let (one, two, three) = (blobs('a', 'b'), blobs('a', 'c'), blobs('d', 'b'));
        let make_tree = |items: &[(u8, &EntryBlobs)]| -> EntryTree {
            items
                .iter()
                .map(|(n, entry_blobs)| (id(*n), (*entry_blobs).clone()))
                .collect()
        };
        // 1 unchanged, 2 changed at head, 3 changed at upstream, 4 added at upstream, 5 removed
        // at head, 6 changed the same on both sides, 7 changed differently, 8 removed at upstream
        // and changed at head, 9 entry changed at head and store at upstream, 10 removed at head
        // and changed at upstream, 11 added differently on both sides, 12 removed on both sides,
        // 13 removed at upstream.
        let merge_base = make_tree(&[
            (1, &one),
            (2, &one),
            (3, &one),
            (5, &one),
            (6, &one),
            (7, &one),
            (8, &one),
            (9, &one),
            (10, &one),
            (12, &one),
            (13, &one),
        ]);
        let head = make_tree(&[
            (1, &one),
            (2, &two),
            (3, &one),
            (6, &two),
            (7, &two),
            (8, &two),
            (9, &three),
            (11, &one),
            (13, &one),
        ]);
        let upstream = make_tree(&[
            (1, &one),
            (2, &one),
            (3, &two),
            (4, &three),
            (5, &one),
            (6, &two),
            (7, &three),
            (9, &two),
            (10, &two),
            (11, &two),
        ]);
        let prediction = predict_merge(&merge_base, &head, &upstream);
        assert_eq!(
            prediction.tree,
            make_tree(&[(1, &one), (2, &two), (3, &two), (4, &three), (6, &two)])
        );
        assert_eq!(
            prediction.conflict_ids,
            [id(7), id(8), id(9), id(10), id(11)]
        );
    }

    #[test]
    fn the_expected_tree_takes_the_chosen_side_of_each_conflict() {
        let (one, two) = (blobs('a', 'b'), blobs('a', 'c'));
        let head: EntryTree = [(id(1), one.clone()), (id(2), one.clone())].into();
        let upstream: EntryTree = [(id(1), two.clone()), (id(3), two.clone())].into();
        let prediction = Prediction {
            tree: [(id(4), one.clone())].into(),
            conflict_ids: vec![id(1), id(2), id(3)],
        };
        let choices = BTreeMap::from([
            (id(1), Choice::Theirs),
            (id(2), Choice::Theirs),
            (id(3), Choice::Mine),
        ]);
        assert_eq!(
            expected_tree(&prediction, &head, &upstream, &choices),
            Some([(id(1), two.clone()), (id(4), one.clone())].into())
        );
        let choices = BTreeMap::from([(id(1), Choice::Mine), (id(2), Choice::Mine)]);
        assert_eq!(expected_tree(&prediction, &head, &upstream, &choices), None);
        assert_eq!(subtree(&head, &[id(2), id(3)]), [(id(2), one)].into());
    }

    fn entry(path: &str) -> Entry {
        Entry {
            path: path.parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: Encryption::File,
        }
    }

    #[test]
    fn recorded_hashes_need_the_same_path() {
        let mut state = State::default();
        let path: HomePath = "~/.a".parse().unwrap();
        state.record(id(1), &path, hash(1));
        assert_eq!(recorded_hash(&state, id(1), &entry("~/.a")), Some(hash(1)));
        assert_eq!(recorded_hash(&state, id(1), &entry("~/.moved")), None);
        assert_eq!(recorded_hash(&state, id(2), &entry("~/.a")), None);
    }

    fn home_file(file: Option<FileId>) -> Option<HomeFile> {
        file.map(|file_id| HomeFile {
            bytes: Vec::new(),
            permissions: "0600".parse().unwrap(),
            file_id,
        })
    }

    #[test]
    fn duplicate_paths_and_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        std::fs::write(&a, b"").unwrap();
        std::fs::write(dir.path().join("b"), b"").unwrap();
        let file_a = crate::fs::home::file_id_of(&a);
        let file_b = crate::fs::home::file_id_of(&dir.path().join("b"));

        let check = |paths: [&str; 2], files: [Option<FileId>; 2]| {
            let entries = paths.map(entry);
            let files = files.map(home_file);
            check_duplicates(entries.iter().zip(files.iter().map(Option::as_ref)))
        };
        assert!(check(["~/.a", "~/.b"], [file_a, file_b]).is_ok());
        assert!(check(["~/.a", "~/.b"], [None, None]).is_ok());
        assert!(matches!(
            check(["~/.a", "~/.b"], [file_a, file_a]),
            Err(Error::DuplicateEntry { path }) if path == "~/.b"
        ));
        assert!(matches!(
            check(["~/.Zshrc", "~/.zshrc"], [None, None]),
            Err(Error::DuplicateEntry { path }) if path == "~/.zshrc"
        ));
        // Only ASCII case is folded: these are two entries until both files exist.
        assert!(check(["~/.Ä", "~/.ä"], [None, None]).is_ok());
    }
}

//! What a sync will do, worked out from git objects and home files before anything changes.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use crate::crypto::{ContentHash, StoreKeys};
use crate::data::codec;
use crate::data::entry::{Entry, EntryId, id_from_file_name};
use crate::data::{ENTRIES_DIR, STORE_DIR};
use crate::fs::home::{HomeFile, read_home_file_if_present};
use crate::git::{CommitId, Git, ObjectId};
use crate::state::State;
use crate::{Error, Result};

/// The blobs of one entry's two files: `entries/<id>.toml` and `store/<id>`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct EntryBlobs {
    pub entry_blob: ObjectId,
    pub store_blob: ObjectId,
}

/// The entries of one commit, as blob ids. Reading them is a separate step.
pub(crate) type EntryTree = BTreeMap<EntryId, EntryBlobs>;

/// Lists the entries of `commit`. Every item in `entries/` and `store/` must be a blob (a file or a
/// symlink) named for an id, and each id must have both.
pub(crate) fn entry_tree(git: &Git, commit: &CommitId) -> Result<EntryTree> {
    let mut entry_blobs = BTreeMap::new();
    for item in git.list_dir(commit, ENTRIES_DIR)? {
        if !item.is_blob {
            return Err(Error::InvalidRepoLayout(
                "an item in entries/ is a directory or a submodule",
            ));
        }
        entry_blobs.insert(id_from_file_name(&item.name)?, item.object);
    }
    let mut store_blobs = BTreeMap::new();
    for item in git.list_dir(commit, STORE_DIR)? {
        if !item.is_blob {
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

/// The result of [`predict_merge`].
#[derive(Debug)]
pub(crate) struct Prediction {
    /// The entries the merge gives, without those in `conflict_ids`.
    pub tree: EntryTree,
    /// Entries both sides changed differently.
    pub conflict_ids: Vec<EntryId>,
}

/// The entries a merge of `ours` and `theirs` gives, worked out entry by entry against their merge
/// base, with an entry's two files taken together.
pub(crate) fn predict_merge(
    merge_base_tree: &EntryTree,
    ours: &EntryTree,
    theirs: &EntryTree,
) -> Prediction {
    let ids: BTreeSet<EntryId> = merge_base_tree
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .copied()
        .collect();
    let mut tree = EntryTree::new();
    let mut conflict_ids = Vec::new();
    for id in ids {
        let (base, our, their) = (merge_base_tree.get(&id), ours.get(&id), theirs.get(&id));
        let result = if our == their || base == their {
            our
        } else if base == our {
            their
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

/// Reads and parses every entry of `tree`.
pub(crate) fn read_entries(git: &Git, tree: &EntryTree) -> Result<BTreeMap<EntryId, Entry>> {
    let blobs: Vec<ObjectId> = tree.values().map(|b| b.entry_blob.clone()).collect();
    let mut entries = BTreeMap::new();
    for (id, bytes) in tree.keys().zip(git.read_blobs(&blobs)?) {
        let text =
            std::str::from_utf8(&bytes).map_err(|_| Error::InvalidEntry("not UTF-8 text"))?;
        entries.insert(*id, Entry::from_toml(text)?);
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

/// The home file of each entry; `None` for a missing file. Any other failure stops the sync.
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
/// that are the same file.
pub(crate) fn check_duplicates(
    entries: &BTreeMap<EntryId, Entry>,
    home_files: &BTreeMap<EntryId, Option<HomeFile>>,
) -> Result<()> {
    let mut paths = HashSet::new();
    let mut files = Vec::new();
    for (id, entry) in entries {
        let same_path = !paths.insert(entry.path.as_str().to_ascii_lowercase());
        let file = home_files
            .get(id)
            .and_then(Option::as_ref)
            .map(|f| f.file_id);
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
/// since the merge base: the local commit would then conflict with the upstream's change.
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
        // 1 unchanged, 2 changed by us, 3 changed by them, 4 added by them, 5 removed by us,
        // 6 changed the same on both sides, 7 changed differently, 8 removed by them and
        // changed by us, 9 entry changed by us and store by them, 10 removed by us and changed by
        // them, 11 added differently on both sides, 12 removed on both sides, 13 removed by them.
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
        let ours = make_tree(&[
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
        let theirs = make_tree(&[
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
        let prediction = predict_merge(&merge_base, &ours, &theirs);
        assert_eq!(
            prediction.tree,
            make_tree(&[(1, &one), (2, &two), (3, &two), (4, &three), (6, &two)])
        );
        assert_eq!(
            prediction.conflict_ids,
            [id(7), id(8), id(9), id(10), id(11)]
        );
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

        let entries: BTreeMap<EntryId, Entry> =
            [(id(1), entry("~/.a")), (id(2), entry("~/.b"))].into();
        let separate = [(id(1), home_file(file_a)), (id(2), home_file(file_b))].into();
        assert!(check_duplicates(&entries, &separate).is_ok());
        let missing = [(id(1), home_file(None)), (id(2), home_file(None))].into();
        assert!(check_duplicates(&entries, &missing).is_ok());

        let same_file = [(id(1), home_file(file_a)), (id(2), home_file(file_a))].into();
        assert!(matches!(
            check_duplicates(&entries, &same_file),
            Err(Error::DuplicateEntry { path }) if path == "~/.b"
        ));
        let cased: BTreeMap<EntryId, Entry> =
            [(id(1), entry("~/.Zshrc")), (id(2), entry("~/.zshrc"))].into();
        assert!(matches!(
            check_duplicates(&cased, &missing),
            Err(Error::DuplicateEntry { path }) if path == "~/.zshrc"
        ));
        // Only ASCII case is folded: these are two entries until both files exist.
        let unicode: BTreeMap<EntryId, Entry> =
            [(id(1), entry("~/.Ä")), (id(2), entry("~/.ä"))].into();
        assert!(check_duplicates(&unicode, &missing).is_ok());
    }
}

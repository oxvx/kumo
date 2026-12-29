//! Reading a commit of the data repository: its top-level layout, `kumo.toml`, `.gitattributes`
//! and entries, each checked from the sizes git lists before any of their blobs is read.

use std::collections::{BTreeMap, BTreeSet};

use crate::crypto::sealed::SealedKey;
use crate::data::entry::{Entry, EntryId, id_from_file_name};
use crate::data::manifest::Manifest;
use crate::data::{
    ATTRIBUTES_CONTENTS, ATTRIBUTES_FILE, ENTRIES_DIR, KUMO_PATHS, MANIFEST_FILE, MAX_ENTRIES,
    MAX_STORE_BYTES, MAX_TEXT_BYTES, STORE_DIR,
};
use crate::git::{CommitId, Git, ItemKind, ItemMode, MAX_BLOB_BYTES, ObjectId, TreeItem};
use crate::{Error, Result, Source};

/// The blobs of one entry's two files, `entries/<id>.toml` and `store/<id>`, and the size of the
/// store file in bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct EntryBlobs {
    pub entry_blob: ObjectId,
    pub store_blob: ObjectId,
    pub store_size: u64,
}

/// The entries of one commit, as blob ids.
pub(crate) type EntryTree = BTreeMap<EntryId, EntryBlobs>;

/// What a commit holds, once one of the `read_` functions of this module has checked it.
#[derive(Debug)]
pub(crate) struct CommitView {
    pub sealed_key: Option<SealedKey>,
    pub tree: EntryTree,
}

/// The size in bytes of the store file of each entry of `tree`.
pub(crate) fn store_sizes(tree: &EntryTree) -> BTreeMap<EntryId, u64> {
    tree.iter()
        .map(|(id, blobs)| (*id, blobs.store_size))
        .collect()
}

/// The largest item kumo writes in `entries/`, as a tree object stores it: the mode `100644` and
/// a space, `<id>.toml`, a NUL and a SHA-256 object id. Items of `store/` are shorter.
const MAX_ITEM_RECORD_BYTES: u64 = 7 + 17 + 1 + 32;

/// The largest `entries/` or `store/` tree object that is listed: twice the size of
/// [`MAX_ENTRIES`] of the largest items.
const MAX_DIR_TREE_BYTES: u64 = 2 * MAX_ENTRIES as u64 * MAX_ITEM_RECORD_BYTES;

/// The largest top-level tree object that is listed.
pub(crate) const MAX_TOP_TREE_BYTES: u64 = 4096;

/// How many times larger than the bounds above the trees of a merge base may be.
const MERGE_BASE_TREE_FACTOR: u64 = 16;

const MANIFEST_NOT_A_FILE: &str = "kumo.toml is not a regular file";
const MANIFEST_TOO_LARGE: &str = "kumo.toml is larger than 64 KiB";
const ENTRIES_NOT_A_DIR: &str = "entries/ is a file, a symlink or a submodule";
const STORE_NOT_A_DIR: &str = "store/ is a file, a symlink or a submodule";
const ENTRY_FILE_TOO_LARGE: &str = "an entry file is larger than 64 KiB";

/// [`Error::InvalidRepoLayout`] with `reason`, naming `from`.
fn invalid(reason: &'static str, from: Source) -> Error {
    Error::InvalidRepoLayout { reason, from }
}

/// Reads `commit`, a commit of this Mac, as [`read_checked`] does.
pub(crate) fn read_commit(git: &Git, commit: &CommitId) -> Result<CommitView> {
    read_checked(git, commit, Source::ThisMac)
}

/// Reads `commit`, a commit fetched from the remote, as [`read_checked`] does.
pub(crate) fn read_upstream(git: &Git, commit: &CommitId) -> Result<CommitView> {
    read_checked(git, commit, Source::Remote)
}

/// Reads `commit`, the merge a sync made, as [`read_checked`] does.
pub(crate) fn read_merged(git: &Git, commit: &CommitId) -> Result<CommitView> {
    read_checked(git, commit, Source::Merge)
}

/// Reads `commit` after checking, in this order: the sizes of its trees (see
/// [`check_tree_sizes`]); that no name appears twice at the top level; `kumo.toml` (see
/// [`read_manifest`]); that the top level holds no names other than [`KUMO_PATHS`];
/// `.gitattributes` (see [`check_attributes`]); and the entries (see [`entry_tree`]) with the
/// limits. A failed check names `from`.
fn read_checked(git: &Git, commit: &CommitId, from: Source) -> Result<CommitView> {
    check_tree_sizes(git, commit, 1, from)?;
    let top = git.list_top(commit)?;
    check_unique(&top, from)?;
    let manifest = read_manifest(git, &top, from)?;
    if let Some(item) = top
        .iter()
        .find(|item| !KUMO_PATHS.contains(&item.name.as_str()))
    {
        return Err(Error::UnexpectedTopLevel {
            name: item.name.clone(),
            from,
        });
    }
    check_attributes(git, &top, from)?;
    let tree = entry_tree(git, commit, &top, from, true)?;
    Ok(CommitView {
        sealed_key: manifest.sealed_key,
        tree,
    })
}

/// Reads `commit`, the merge base of a sync, checking only the sizes of its trees against bounds
/// [`MERGE_BASE_TREE_FACTOR`] times larger, that no name appears twice at the top level,
/// `kumo.toml`, and the rules of [`entry_tree`] without the limits. A failed check names
/// [`Source::MergeBase`].
pub(crate) fn read_merge_base(git: &Git, commit: &CommitId) -> Result<CommitView> {
    let from = Source::MergeBase;
    check_tree_sizes(git, commit, MERGE_BASE_TREE_FACTOR, from)?;
    let top = git.list_top(commit)?;
    check_unique(&top, from)?;
    let manifest = read_manifest(git, &top, from)?;
    let tree = entry_tree(git, commit, &top, from, false)?;
    Ok(CommitView {
        sealed_key: manifest.sealed_key,
        tree,
    })
}

/// Refuses `commit` when its top-level tree is larger than [`MAX_TOP_TREE_BYTES`], or its
/// `entries/` or `store/` tree larger than [`MAX_DIR_TREE_BYTES`], each times `factor`, before any
/// of them is listed.
fn check_tree_sizes(git: &Git, commit: &CommitId, factor: u64, from: Source) -> Result<()> {
    let revs = [
        format!("{commit}^{{tree}}"),
        format!("{commit}:{ENTRIES_DIR}"),
        format!("{commit}:{STORE_DIR}"),
    ];
    let bounds = [
        (MAX_TOP_TREE_BYTES, "the top level has too many items"),
        (MAX_DIR_TREE_BYTES, "entries/ has too many items"),
        (MAX_DIR_TREE_BYTES, "store/ has too many items"),
    ];
    for (size, (bound, reason)) in git.tree_sizes(&revs)?.into_iter().zip(bounds) {
        if size.is_some_and(|size| size > bound.saturating_mul(factor)) {
            return Err(invalid(reason, from));
        }
    }
    Ok(())
}

/// Refuses `items` of one tree when a name appears twice.
fn check_unique(items: &[TreeItem], from: Source) -> Result<()> {
    let mut names = BTreeSet::new();
    if items.iter().all(|item| names.insert(item.name.as_str())) {
        Ok(())
    } else {
        Err(invalid("a name appears twice in one folder", from))
    }
}

/// The item named `name` in `top`.
fn find<'a>(top: &'a [TreeItem], name: &str) -> Option<&'a TreeItem> {
    top.iter().find(|item| item.name == name)
}

/// The size git lists for `item`, which must be a blob.
fn blob_size(item: &TreeItem) -> Result<u64> {
    item.size.ok_or(Error::GitOutput { command: "ls-tree" })
}

/// Reads one blob, which must be a blob object.
fn read_blob(git: &Git, object: &ObjectId) -> Result<Vec<u8>> {
    let [bytes]: [Vec<u8>; 1] = git
        .read_blobs(std::slice::from_ref(object))?
        .try_into()
        .map_err(|_| Error::GitOutput {
            command: "cat-file",
        })?;
    Ok(bytes)
}

/// Parses the `kumo.toml` of `top`, a regular file of at most [`MAX_TEXT_BYTES`].
/// [`Error::NotADataRepo`] when there is none, or it is a directory or a submodule.
fn read_manifest(git: &Git, top: &[TreeItem], from: Source) -> Result<Manifest> {
    let item = find(top, MANIFEST_FILE)
        .filter(|item| item.mode.kind() == ItemKind::Blob)
        .ok_or(Error::NotADataRepo)?;
    if item.mode != ItemMode::Regular {
        return Err(invalid(MANIFEST_NOT_A_FILE, from));
    }
    if blob_size(item)? > MAX_TEXT_BYTES {
        return Err(invalid(MANIFEST_TOO_LARGE, from));
    }
    Manifest::from_toml(&read_blob(git, &item.object)?)
}

/// Refuses a `.gitattributes` in `top` that is missing, not a regular file or other than
/// [`ATTRIBUTES_CONTENTS`]; it is read only when its size is that of [`ATTRIBUTES_CONTENTS`].
fn check_attributes(git: &Git, top: &[TreeItem], from: Source) -> Result<()> {
    let expected = ATTRIBUTES_CONTENTS.as_bytes();
    let valid = match find(top, ATTRIBUTES_FILE) {
        Some(item) if item.mode == ItemMode::Regular => {
            blob_size(item)? == byte_size(expected) && read_blob(git, &item.object)? == expected
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Error::InvalidAttributes { from })
    }
}

/// The entries of `commit`, whose top-level items are `top`. `entries/` and `store/` are each a
/// directory or absent. No name may appear twice in them, every item in them must be a regular
/// file named for an id, and each id must have both. With `limits`, there are at most
/// [`MAX_ENTRIES`] entries, no entry file is larger than [`MAX_TEXT_BYTES`], no store file is
/// larger than [`MAX_BLOB_BYTES`] and the store files are at most [`MAX_STORE_BYTES`] in total. A
/// failed check names `from`.
fn entry_tree(
    git: &Git,
    commit: &CommitId,
    top: &[TreeItem],
    from: Source,
    limits: bool,
) -> Result<EntryTree> {
    let entry_items = dir_items(git, commit, top, ENTRIES_DIR, ENTRIES_NOT_A_DIR, from)?;
    if limits {
        check_entry_count(entry_items.len(), from)?;
    }
    let mut entry_blobs = BTreeMap::new();
    for item in entry_items {
        if item.mode != ItemMode::Regular {
            return Err(invalid("an item in entries/ is not a regular file", from));
        }
        let id = id_from_file_name(&item.name)?;
        if limits && blob_size(&item)? > MAX_TEXT_BYTES {
            return Err(invalid(ENTRY_FILE_TOO_LARGE, from));
        }
        entry_blobs.insert(id, item.object);
    }
    let mut store_blobs = BTreeMap::new();
    for item in dir_items(git, commit, top, STORE_DIR, STORE_NOT_A_DIR, from)? {
        if item.mode != ItemMode::Regular {
            return Err(invalid("an item in store/ is not a regular file", from));
        }
        let id = item
            .name
            .parse::<EntryId>()
            .map_err(|_| Error::InvalidEntryFileName(item.name.clone()))?;
        let size = blob_size(&item)?;
        if limits && size > MAX_BLOB_BYTES {
            return Err(invalid("a store file is larger than 16 MiB", from));
        }
        store_blobs.insert(id, (item.object, size));
    }
    if !entry_blobs.keys().eq(store_blobs.keys()) {
        return Err(invalid(
            "entries/ and store/ do not name the same ids",
            from,
        ));
    }
    if limits {
        check_store_total(store_blobs.values().map(|(_, size)| *size), from)?;
    }
    Ok(entry_blobs
        .into_iter()
        .zip(store_blobs.into_values())
        .map(|((id, entry_blob), (store_blob, store_size))| {
            let blobs = EntryBlobs {
                entry_blob,
                store_blob,
                store_size,
            };
            (id, blobs)
        })
        .collect())
}

/// The items directly inside directory `dir` of `commit`, whose top-level items are `top`; empty
/// when `dir` is absent. [`Error::InvalidRepoLayout`] with `not_a_dir` when `dir` is there but not
/// a directory, and when a name appears twice in it.
fn dir_items(
    git: &Git,
    commit: &CommitId,
    top: &[TreeItem],
    dir: &str,
    not_a_dir: &'static str,
    from: Source,
) -> Result<Vec<TreeItem>> {
    let items = match find(top, dir) {
        None => Vec::new(),
        Some(item) if item.mode == ItemMode::Tree => git.list_dir(commit, dir)?,
        Some(_) => return Err(invalid(not_a_dir, from)),
    };
    check_unique(&items, from)?;
    Ok(items)
}

/// [`Error::TooManyEntries`] naming `from` when `count` is more than [`MAX_ENTRIES`].
pub(crate) fn check_entry_count(count: usize, from: Source) -> Result<()> {
    if count > MAX_ENTRIES {
        return Err(Error::TooManyEntries {
            limit: MAX_ENTRIES,
            from,
        });
    }
    Ok(())
}

/// [`Error::StoreTooLarge`] naming `from` when `sizes` add up to more than [`MAX_STORE_BYTES`].
pub(crate) fn check_store_total(sizes: impl IntoIterator<Item = u64>, from: Source) -> Result<()> {
    let total = sizes
        .into_iter()
        .try_fold(0_u64, u64::checked_add)
        .filter(|&total| total <= MAX_STORE_BYTES);
    match total {
        Some(_) => Ok(()),
        None => Err(Error::StoreTooLarge {
            limit: MAX_STORE_BYTES,
            from,
        }),
    }
}

/// [`Error::EntryFileTooLarge`] when the entry file of `entry` would be larger than
/// [`MAX_TEXT_BYTES`].
pub(crate) fn check_entry_file(entry: &Entry) -> Result<()> {
    if byte_size(entry.to_toml()?.as_bytes()) > MAX_TEXT_BYTES {
        return Err(Error::EntryFileTooLarge {
            limit: MAX_TEXT_BYTES,
        });
    }
    Ok(())
}

/// [`Error::EncodedTooLarge`] when `stored`, the store of `entry` about to be written, is larger
/// than [`MAX_BLOB_BYTES`].
pub(crate) fn check_encoded(entry: &Entry, stored: &[u8]) -> Result<()> {
    if byte_size(stored) > MAX_BLOB_BYTES {
        return Err(Error::EncodedTooLarge {
            path: entry.path.to_string(),
            limit: MAX_BLOB_BYTES,
        });
    }
    Ok(())
}

/// The length of `bytes`, as a size in bytes.
pub(crate) fn byte_size(bytes: &[u8]) -> u64 {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_count_may_reach_the_limit() {
        assert!(check_entry_count(MAX_ENTRIES, Source::Remote).is_ok());
        assert!(matches!(
            check_entry_count(MAX_ENTRIES + 1, Source::Change),
            Err(Error::TooManyEntries {
                limit: MAX_ENTRIES,
                from: Source::Change
            })
        ));
    }

    #[test]
    fn the_store_total_may_reach_the_limit() {
        let half = MAX_STORE_BYTES / 2;
        assert!(check_store_total([], Source::ThisMac).is_ok());
        assert!(check_store_total([half, half], Source::ThisMac).is_ok());
        assert!(matches!(
            check_store_total([half, half, 1], Source::ThisMac),
            Err(Error::StoreTooLarge {
                limit: MAX_STORE_BYTES,
                from: Source::ThisMac
            })
        ));
    }

    #[test]
    fn a_store_total_that_overflows_is_too_large() {
        assert!(matches!(
            check_store_total([u64::MAX, 1, 0], Source::Remote),
            Err(Error::StoreTooLarge {
                from: Source::Remote,
                ..
            })
        ));
        assert!(matches!(
            check_store_total([u64::MAX], Source::Remote),
            Err(Error::StoreTooLarge { .. })
        ));
    }

    #[test]
    fn a_store_may_reach_the_limit_on_one_store_file() {
        let entry = Entry {
            path: "~/.a".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: crate::data::entry::Encryption::File,
        };
        let largest = usize::try_from(MAX_BLOB_BYTES).unwrap();
        assert!(check_encoded(&entry, &vec![0; largest]).is_ok());
        assert!(matches!(
            check_encoded(&entry, &vec![0; largest + 1]),
            Err(Error::EncodedTooLarge { path, limit: MAX_BLOB_BYTES }) if path == "~/.a"
        ));
    }

    #[test]
    fn the_limits_are_the_ones_messages_name() {
        assert_eq!(MAX_TEXT_BYTES, 64 * 1024);
        assert_eq!(MAX_BLOB_BYTES, 16 * 1024 * 1024);
    }

    #[test]
    fn the_tree_bounds_hold_the_largest_trees_kumo_writes() {
        let record = "100644 ".len() + "000000000001.toml".len() + 1 + 32;
        assert_eq!(MAX_ITEM_RECORD_BYTES, record as u64);
        assert!(MAX_DIR_TREE_BYTES >= MAX_ENTRIES as u64 * MAX_ITEM_RECORD_BYTES);
        let top: usize = KUMO_PATHS.iter().map(|name| 7 + name.len() + 1 + 32).sum();
        assert!((top as u64) < 300);
    }
}

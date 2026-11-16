//! Adding a home file to the data repository.

use std::path::Path;

use crate::crypto::ContentHash;
use crate::data::entry::{Encryption, Entry, EntryId, load_entries};
use crate::data::manifest::Manifest;
use crate::data::{ENTRIES_DIR, MANIFEST_FILE, entry_file, store_file};
use crate::fs;
use crate::fs::home::{HomePath, file_id_of, read_home_file};
use crate::state::State;
use crate::sync::commit::{RepoWrite, add_subject, encode_store};
use crate::sync::{Ctx, Prompts, Session, new_sealed_key};
use crate::{Error, Result};

/// Encrypts the whole home file `path` into the data repository and commits it locally.
///
/// Starts like [`RepoWrite::begin`], which unstages everything in the data repository. The home
/// file is read and checked against the tracked entries before any question. Then takes the store
/// keys from `session`, asking for the passphrase when it does not have them, or asks for a new
/// passphrase when the data repository has no data key yet; a new key is kept in `session` only
/// when the commit and the state are saved. `None` when the user cancels.
pub fn add(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    path: &HomePath,
) -> Result<Option<EntryId>> {
    let mut repo_write = RepoWrite::begin(ctx)?;
    let data_repo = &ctx.paths().data_repo;
    let home = &ctx.env().home;
    let file = read_home_file(path, home, data_repo)?;
    let entries = load_entries(&data_repo.join(ENTRIES_DIR))?;
    let same_file = |entry: &Entry| {
        entry.path == *path || file_id_of(&entry.path.expand(home)) == Some(file.file_id)
    };
    if entries.values().any(same_file) {
        return Err(Error::AlreadyTracked {
            path: path.to_string(),
        });
    }
    let manifest = Manifest::load(&data_repo.join(MANIFEST_FILE))?;
    let mut state = State::load(&ctx.paths().state)?;

    let id = unused_id(data_repo)?;
    let entry = Entry {
        path: path.clone(),
        permissions: file.permissions,
        encryption: Encryption::File,
    };
    let mut new_keys = None;
    let stored = if let Some(sealed_key) = &manifest.sealed_key {
        let Some(keys) = session.unlock(sealed_key, prompts)? else {
            return Ok(None);
        };
        encode_store(id, &entry, keys, &file.bytes)?
    } else {
        let Some((sealed_key, keys)) = new_sealed_key(ctx.kdf(), prompts)? else {
            return Ok(None);
        };
        let stored = encode_store(id, &entry, &keys, &file.bytes)?;
        new_keys = Some((sealed_key.key_id(), keys));
        repo_write.write_manifest(&Manifest {
            sealed_key: Some(sealed_key),
        })?;
        stored
    };

    repo_write.write_store(id, &stored)?;
    repo_write.write_entry(id, &entry)?;
    state.record(id, path, ContentHash::of(&file.bytes));
    repo_write.commit(&add_subject(path), &mut state)?;
    if let Some((key_id, keys)) = new_keys {
        session.remember_store_keys(key_id, keys);
    }
    Ok(Some(id))
}

/// A new entry id whose entry and store files do not exist in `data_repo`.
fn unused_id(data_repo: &Path) -> Result<EntryId> {
    loop {
        let id = EntryId::generate()?;
        if !fs::exists_no_follow(&data_repo.join(entry_file(id)))?
            && !fs::exists_no_follow(&data_repo.join(store_file(id)))?
        {
            return Ok(id);
        }
    }
}

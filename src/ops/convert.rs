//! Changing the encryption of one tracked entry, from its store at `HEAD`. The home file is never
//! read.

use crate::crypto::StoreKeys;
use crate::crypto::sealed::SealedKey;
use crate::data::codec;
use crate::data::entry::{Encryption, Entry, EntryId};
use crate::fs::home::HomePath;
use crate::ops::files::Scan;
use crate::state::State;
use crate::sync::commit::{RepoWrite, StartingHead, convert_subject, encode_store};
use crate::sync::{
    Ctx, NO_SEALED_KEY, Prompts, Session, TrackedEntry, byte_size, check_encoded, check_entry_file,
    check_store_total, tracked_entry_at,
};
use crate::{Error, Result, Source};

/// What [`inspect`] found in an entry's content at `HEAD`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Inspection {
    pub id: EntryId,
    pub path: HomePath,
    pub encryption: Encryption,
    pub scan: Scan,
}

/// What [`convert`] committed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Converted {
    pub id: EntryId,
    pub path: HomePath,
    pub from: Encryption,
    pub to: Encryption,
}

/// Reads and decodes entry `id`'s store at `HEAD`, to offer its variables and warn before it is
/// stored without encryption. Never reads the home file. [`Error::NotTracked`] when `HEAD` has no
/// entry `id`. `None` when the user cancels.
pub fn inspect(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    id: EntryId,
) -> Result<Option<Inspection>> {
    let git = ctx.git();
    let TrackedEntry {
        entry,
        stored,
        sealed_key,
        ..
    } = tracked_entry_at(git, git.head()?.as_ref(), id)?;
    let Some(keys) = unlock(sealed_key.as_ref(), session, prompts)? else {
        return Ok(None);
    };
    let content = codec::decode(id, &entry, keys, &stored)?;
    Ok(Some(Inspection {
        id,
        path: entry.path,
        encryption: entry.encryption,
        scan: Scan::of(&content),
    }))
}

/// Re-encodes entry `id`'s store at `HEAD` with `to`, in one local commit. Never reads the home
/// file, and keeps the hash recorded for the entry.
/// [`Error::NotTracked`] when `HEAD` has no entry `id`, [`Error::NothingToCommit`] when its
/// encryption is already `to`, and [`Error::EntryFileTooLarge`] when the new entry file would be
/// larger than [`crate::data::MAX_TEXT_BYTES`]; all before any question. After the passphrase
/// question, the new store must be at most [`crate::git::MAX_BLOB_BYTES`] and the stores after the
/// commit must add up to at most [`crate::data::MAX_STORE_BYTES`], then [`RepoWrite::begin`]
/// refuses a git operation started meanwhile and, with [`Error::HeadMoved`], a `HEAD` moved
/// meanwhile, before the data repository changes. `None` when the user cancels.
pub fn convert(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    id: EntryId,
    to: &Encryption,
) -> Result<Option<Converted>> {
    let start = StartingHead::read(ctx)?;
    let TrackedEntry {
        entry: old,
        stored,
        sealed_key,
        mut store_sizes,
    } = tracked_entry_at(ctx.git(), start.commit(), id)?;
    if old.encryption == *to {
        return Err(Error::NothingToCommit);
    }
    let new = Entry {
        encryption: to.clone(),
        ..old.clone()
    };
    check_entry_file(&new)?;
    let mut state = State::load(&ctx.paths().state)?;
    let Some(keys) = unlock(sealed_key.as_ref(), session, prompts)? else {
        return Ok(None);
    };
    let content = codec::decode(id, &old, keys, &stored)?;
    let new_stored = encode_store(id, &new, keys, &content)?;
    check_encoded(&new, &new_stored)?;
    store_sizes.insert(id, byte_size(&new_stored));
    check_store_total(store_sizes.into_values(), Source::Change)?;

    let mut repo_write = RepoWrite::begin(ctx, &start)?;
    repo_write.write_entry_file(id, &new)?;
    repo_write.write_store_file(id, &new_stored)?;
    repo_write.commit(&convert_subject(&new.path, to), &mut state)?;
    Ok(Some(Converted {
        id,
        path: new.path,
        from: old.encryption,
        to: new.encryption,
    }))
}

/// The store keys of `sealed_key`, unlocked with `session`. [`Error::InvalidManifest`] when there
/// is none. `None` when the user cancels.
fn unlock<'s>(
    sealed_key: Option<&SealedKey>,
    session: &'s mut Session,
    prompts: &mut dyn Prompts,
) -> Result<Option<&'s StoreKeys>> {
    let sealed_key = sealed_key.ok_or(Error::InvalidManifest(NO_SEALED_KEY))?;
    session.unlock(sealed_key, prompts)
}

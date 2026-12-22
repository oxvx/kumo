//! Applying the decisions of a sync to the state and the home files: forgetting removed entries,
//! recording hashes and writing received content.

use crate::crypto::ContentHash;
use crate::data::entry::EntryId;
use crate::fs::Permissions;
use crate::fs::home::{HomePath, read_home_file_if_present, write_home_file};
use crate::state::State;
use crate::sync::Ctx;
use crate::sync::backup::Backups;
use crate::{Error, Result};

/// Content to write to the home file of one entry.
pub(crate) struct HomeWrite {
    pub id: EntryId,
    pub path: HomePath,
    pub permissions: Permissions,
    pub bytes: Vec<u8>,
    /// The hash of the home file when the entry was judged; `None` when it did not exist.
    pub judged_hash: Option<ContentHash>,
}

/// An entry whose home file already has the content it keeps, with that content's hash.
pub(crate) struct HashRecord {
    pub id: EntryId,
    pub path: HomePath,
    pub hash: ContentHash,
}

/// What a sync does to the state and the home files.
#[derive(Default)]
pub(crate) struct HomeActions {
    /// Recorded entries the merge removes.
    pub forget: Vec<EntryId>,
    pub record: Vec<HashRecord>,
    pub write: Vec<HomeWrite>,
}

/// Removes `home.forget` from the state, records `home.record`, then writes `home.write`, copying
/// each home file it replaces to `backups` first. When a write or its backup fails, saves `state`
/// with what was done and returns that error, even when saving fails too.
pub(crate) fn apply_actions(
    ctx: &Ctx,
    state: &mut State,
    home: &HomeActions,
    backups: &mut Backups,
) -> Result<()> {
    for id in &home.forget {
        state.recorded.remove(id);
    }
    for record in &home.record {
        state.record(record.id, &record.path, record.hash);
    }
    let written = write_homes(ctx, state, &home.write, backups);
    if written.is_err() {
        let _ = state.save(&ctx.paths().state);
    }
    written
}

/// Writes each of `to_write` and records what it wrote in `state`, in order, stopping at the
/// first failure. A home file that no longer has its judged hash is not written:
/// [`Error::HomeFileChanged`]. A home file that exists is copied to `backups` as it reads just
/// before it is replaced, and is not written when the copy fails.
fn write_homes(
    ctx: &Ctx,
    state: &mut State,
    to_write: &[HomeWrite],
    backups: &mut Backups,
) -> Result<()> {
    let home = &ctx.env().home;
    let data_repo = &ctx.paths().data_repo;
    for write in to_write {
        let now = read_home_file_if_present(&write.path, home, data_repo)?;
        if now.as_ref().map(|file| ContentHash::of(&file.bytes)) != write.judged_hash {
            return Err(Error::HomeFileChanged {
                path: write.path.to_string(),
            });
        }
        if let Some(file) = &now {
            backups.save(&write.path, &file.bytes)?;
        }
        write_home_file(
            &write.path,
            home,
            data_repo,
            &write.bytes,
            write.permissions,
        )?;
        state.record(write.id, &write.path, ContentHash::of(&write.bytes));
    }
    Ok(())
}

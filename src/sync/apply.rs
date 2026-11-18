//! Applying the decisions of a sync to the state and the home files: forgetting removed entries,
//! recording hashes and writing received content.

use crate::crypto::ContentHash;
use crate::data::entry::EntryId;
use crate::fs::Permissions;
use crate::fs::home::{HomePath, create_backup, read_home_file_if_present, write_home_file};
use crate::state::State;
use crate::sync::Ctx;
use crate::{Error, Result};

/// Content to write to the home file of one entry.
pub(crate) struct HomeWrite {
    pub id: EntryId,
    pub path: HomePath,
    pub permissions: Permissions,
    pub bytes: Vec<u8>,
    /// The hash of the home file when the entry was judged; `None` when it did not exist.
    pub judged_hash: Option<ContentHash>,
    /// Where the home file's content is saved before it is replaced.
    pub backup: Option<HomePath>,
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

/// Removes `home.forget` from the state, records `home.record`, then writes `home.write`. When a
/// write fails, saves `state` with what was done and returns the write's error, even when saving
/// fails too.
pub(crate) fn apply_actions(ctx: &Ctx, state: &mut State, home: &HomeActions) -> Result<()> {
    for id in &home.forget {
        state.recorded.remove(id);
    }
    for record in &home.record {
        state.record(record.id, &record.path, record.hash);
    }
    let written = write_homes(ctx, state, &home.write);
    if written.is_err() {
        let _ = state.save(&ctx.paths().state);
    }
    written
}

/// Writes each of `to_write` and records what it wrote in `state`, in order, stopping at the
/// first failure. A home file that no longer has its judged hash is not written:
/// [`Error::HomeFileChanged`]. A backup is created before its home file is replaced.
fn write_homes(ctx: &Ctx, state: &mut State, to_write: &[HomeWrite]) -> Result<()> {
    let home = &ctx.env().home;
    let data_repo = &ctx.paths().data_repo;
    for write in to_write {
        let now = read_home_file_if_present(&write.path, home, data_repo)?;
        if now.as_ref().map(|file| ContentHash::of(&file.bytes)) != write.judged_hash {
            return Err(Error::HomeFileChanged {
                path: write.path.to_string(),
            });
        }
        if let (Some(backup), Some(file)) = (&write.backup, &now) {
            create_backup(backup, home, data_repo, &file.bytes)?;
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

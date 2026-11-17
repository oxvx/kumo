//! A summary of the data repository, read without contacting the remote.

use std::collections::BTreeMap;

use crate::Result;
use crate::config::MachineName;
use crate::data::entry::{Entry, EntryId};
use crate::state::State;
use crate::sync::Ctx;
use crate::sync::detect;

/// What the data repository looked like when [`status`] read it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RepoStatus {
    pub machine_name: MachineName,
    /// Entries committed at `HEAD`.
    pub tracked: usize,
    /// Unix time in seconds of the last successful sync.
    pub last_sync: Option<u64>,
    /// Commits at `HEAD` that the last fetched upstream does not have. `None` without an upstream.
    pub unpushed: Option<u32>,
}

/// Reads the status from `HEAD`, the state and the last fetched upstream.
pub fn status(ctx: &Ctx) -> Result<RepoStatus> {
    let git = ctx.git();
    let tracked = match git.head()? {
        Some(head) => detect::entry_tree(git, &head)?.len(),
        None => 0,
    };
    let unpushed = match git.upstream_head()? {
        Some(upstream) => Some(git.divergence(&upstream)?.ahead),
        None => None,
    };
    Ok(RepoStatus {
        machine_name: ctx.machine_name().clone(),
        tracked,
        last_sync: State::load(&ctx.paths().state)?.last_sync,
        unpushed,
    })
}

/// The entries committed at `HEAD`; none before the first commit.
pub fn tracked_entries(ctx: &Ctx) -> Result<BTreeMap<EntryId, Entry>> {
    let git = ctx.git();
    match git.head()? {
        Some(head) => detect::read_entries(git, &detect::entry_tree(git, &head)?),
        None => Ok(BTreeMap::new()),
    }
}

//! A summary of the data repository, read without contacting the remote.

use std::collections::BTreeMap;

use crate::config::MachineName;
use crate::data::entry::{Entry, EntryId};
use crate::git::{CommitId, Git};
use crate::state::State;
use crate::sync::Ctx;
use crate::sync::detect;
use crate::{Error, Result};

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
    tracked_entries_at(git, git.head()?.as_ref())
}

/// The entries committed at `commit`; none when `commit` is `None`.
pub(crate) fn tracked_entries_at(
    git: &Git,
    commit: Option<&CommitId>,
) -> Result<BTreeMap<EntryId, Entry>> {
    match commit {
        Some(commit) => detect::read_entries(git, &detect::entry_tree(git, commit)?),
        None => Ok(BTreeMap::new()),
    }
}

/// One entry committed at `HEAD`, as [`tracked_entry`] read it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TrackedEntry {
    /// The commit `HEAD` pointed to when the entry was read.
    pub head: CommitId,
    pub entry: Entry,
    /// The entry's store at `head`.
    pub stored: Vec<u8>,
}

/// Entry `id` committed at `HEAD` and its store, after checking the layout of every entry at
/// `HEAD`. [`Error::NotTracked`] before the first commit and when `HEAD` has no entry `id`.
pub fn tracked_entry(ctx: &Ctx, id: EntryId) -> Result<TrackedEntry> {
    let git = ctx.git();
    tracked_entry_at(git, git.head()?.as_ref(), id)
}

/// [`tracked_entry`] at `head` instead of `HEAD`; [`Error::NotTracked`] when `head` is `None`.
pub(crate) fn tracked_entry_at(
    git: &Git,
    head: Option<&CommitId>,
    id: EntryId,
) -> Result<TrackedEntry> {
    let head = head.ok_or(Error::NotTracked)?.clone();
    let tree = detect::entry_tree(git, &head)?;
    let blobs = tree.get(&id).ok_or(Error::NotTracked)?;
    let [entry_bytes, stored]: [Vec<u8>; 2] = git
        .read_blobs(&[blobs.entry_blob.clone(), blobs.store_blob.clone()])?
        .try_into()
        .map_err(|_| Error::GitOutput {
            command: "cat-file",
        })?;
    Ok(TrackedEntry {
        head,
        entry: Entry::from_toml(id, &entry_bytes)?,
        stored,
    })
}

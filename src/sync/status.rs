//! A summary of the data repository, read without contacting the remote.

use std::collections::BTreeMap;

use crate::config::MachineName;
use crate::crypto::sealed::SealedKey;
use crate::data::entry::{Entry, EntryId};
use crate::git::{CommitId, Git};
use crate::state::State;
use crate::sync::Ctx;
use crate::sync::detect;
use crate::sync::layout::{read_commit, store_sizes};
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
    /// The URL of the remote `origin`, as [`Git::remote_url`] gives it.
    pub remote_url: Option<String>,
}

/// Reads the status from `HEAD`, the state and the last fetched upstream.
pub fn status(ctx: &Ctx) -> Result<RepoStatus> {
    let git = ctx.git();
    let tracked = match git.head()? {
        Some(head) => read_commit(git, &head)?.tree.len(),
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
        remote_url: git.remote_url()?,
    })
}

/// The entries committed at `HEAD`; none before the first commit.
pub fn tracked_entries(ctx: &Ctx) -> Result<BTreeMap<EntryId, Entry>> {
    let git = ctx.git();
    Ok(tracked_at(git, git.head()?.as_ref())?.entries)
}

/// What a commit of this machine holds, as [`tracked_at`] read it.
#[derive(Debug, Default)]
pub(crate) struct Tracked {
    pub sealed_key: Option<SealedKey>,
    pub entries: BTreeMap<EntryId, Entry>,
    /// The size in bytes of the store file of each entry.
    pub store_sizes: BTreeMap<EntryId, u64>,
}

/// The sealed key, the entries and the sizes of the stores committed at `commit`, once
/// [`read_commit`] has checked it; nothing when `commit` is `None`.
pub(crate) fn tracked_at(git: &Git, commit: Option<&CommitId>) -> Result<Tracked> {
    let Some(commit) = commit else {
        return Ok(Tracked::default());
    };
    let view = read_commit(git, commit)?;
    Ok(Tracked {
        entries: detect::read_entries(git, &view.tree)?,
        store_sizes: store_sizes(&view.tree),
        sealed_key: view.sealed_key,
    })
}

/// One entry of a commit of this machine, as [`tracked_entry_at`] read it.
#[derive(Debug)]
pub(crate) struct TrackedEntry {
    pub entry: Entry,
    /// The entry's store.
    pub stored: Vec<u8>,
    /// The sealed key of the commit.
    pub sealed_key: Option<SealedKey>,
    /// The size in bytes of the store file of each entry of the commit.
    pub store_sizes: BTreeMap<EntryId, u64>,
}

/// Entry `id` committed at `head` and its store, once [`read_commit`] has checked `head`.
/// [`Error::NotTracked`] when `head` is `None` or has no entry `id`.
pub(crate) fn tracked_entry_at(
    git: &Git,
    head: Option<&CommitId>,
    id: EntryId,
) -> Result<TrackedEntry> {
    let view = read_commit(git, head.ok_or(Error::NotTracked)?)?;
    let blobs = view.tree.get(&id).ok_or(Error::NotTracked)?;
    let [entry_bytes, stored]: [Vec<u8>; 2] = git
        .read_blobs(&[blobs.entry_blob.clone(), blobs.store_blob.clone()])?
        .try_into()
        .map_err(|_| Error::GitOutput {
            command: "cat-file",
        })?;
    Ok(TrackedEntry {
        entry: Entry::from_toml(id, &entry_bytes)?,
        stored,
        store_sizes: store_sizes(&view.tree),
        sealed_key: view.sealed_key,
    })
}

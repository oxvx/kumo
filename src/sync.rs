//! What every operation on the data repository shares (the run context, the session, the
//! questions asked of the user and creating a data key), and the sync.

mod apply;
pub mod commit;
mod detect;
mod merge;
mod run;
pub mod safety;
mod status;

use std::collections::BTreeSet;
use std::fmt;

use secrecy::ExposeSecret;

pub use run::run_sync;
pub use status::{RepoStatus, TrackedEntry, status, tracked_entries, tracked_entry};
pub(crate) use status::{tracked_entries_at, tracked_entry_at};

use crate::config::{Config, MachineName};
use crate::crypto::kdf::KdfParams;
use crate::crypto::sealed::SealedKey;
use crate::crypto::{KeyId, SecretString, StoreKeys};
use crate::data::MANIFEST_FILE;
use crate::data::entry::Entry;
use crate::data::manifest::Manifest;
use crate::env::{Env, Paths};
use crate::fs::home::HomePath;
use crate::fs::lock::Lock;
use crate::git::{CommitId, Divergence, Git, Running};
use crate::{Error, Result};

/// Times the passphrase is asked for before giving up.
const PASSPHRASE_ATTEMPTS: usize = 3;

/// The [`Error::InvalidManifest`] reason for entries without a sealed key.
pub(crate) const NO_SEALED_KEY: &str = "entries exist but there is no sealed key";

/// Questions the engine asks the user. A `None` answer, or `false` from `confirm`, means the user
/// cancelled.
pub trait Prompts {
    /// The passphrase of the data repository. `retry` is true after a wrong one.
    fn passphrase(&mut self, retry: bool) -> Option<SecretString>;
    /// A passphrase for a new data key. Implementations ask for it twice and return it only when
    /// both match.
    fn new_passphrase(&mut self) -> Option<SecretString>;
    /// Whether to go ahead with `plan`.
    fn confirm(&mut self, plan: &SyncPlan) -> bool;
    /// Which version of `conflict` to keep.
    fn choose(&mut self, conflict: &Conflict) -> Option<Choice>;
}

/// The version of a conflicting entry to keep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    /// This machine's version: the home file, or the content committed at `HEAD`.
    Mine,
    /// The upstream's version; for a home conflict, the predicted content.
    Theirs,
}

impl Choice {
    /// `mine` for [`Choice::Mine`], `theirs` for [`Choice::Theirs`].
    pub(crate) fn pick<T>(self, mine: T, theirs: T) -> T {
        match self {
            Choice::Mine => mine,
            Choice::Theirs => theirs,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConflictKind {
    /// This machine and the remote committed the entry differently.
    Repository,
    /// The home file differs from the content the merge gives, and is not known to be unchanged
    /// since the last sync.
    Home,
}

/// One version of a conflicting entry: the entry kept with it and its content.
#[derive(Clone, PartialEq, Eq)]
pub struct Version {
    pub entry: Entry,
    pub bytes: Vec<u8>,
}

/// An entry this machine and the remote changed differently. `Debug` shows the lengths of the
/// contents, never the contents. At least one side is `Some`.
#[derive(Clone, PartialEq, Eq)]
pub struct Conflict {
    pub kind: ConflictKind,
    /// `None` when this machine removed the entry. Otherwise the content is the home file's, or the
    /// content committed at `HEAD` when the home file is missing.
    pub mine: Option<Version>,
    /// `None` when the upstream removed the entry. For a home conflict, the predicted content,
    /// which may come from either side.
    pub theirs: Option<Version>,
}

impl Conflict {
    /// The home path of this machine's version, or of the remote's when this machine removed it.
    pub fn path(&self) -> &HomePath {
        let version = self.mine.as_ref().or(self.theirs.as_ref());
        &version.expect("a conflict has a version").entry.path
    }
}

impl fmt::Debug for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = |version: &Option<Version>| version.as_ref().map(|v| v.bytes.len());
        f.debug_struct("Conflict")
            .field("kind", &self.kind)
            .field("path", self.path())
            .field("mine_len", &len(&self.mine))
            .field("theirs_len", &len(&self.theirs))
            .finish()
    }
}

/// A conflicting entry and the version kept of it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Resolved {
    pub path: HomePath,
    /// The kind of conflict the entry had.
    pub kind: ConflictKind,
    pub choice: Choice,
    /// Whether the kept version removes the entry. The home file stays and is no longer synced.
    pub removed: bool,
    /// Where this machine's home file is copied before the kept version replaces it.
    pub backup: Option<HomePath>,
}

/// What a sync is about to do.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SyncPlan {
    /// Home files whose changes are committed and pushed.
    pub send: Vec<HomePath>,
    /// Home files written with content from the remote.
    pub receive: Vec<HomePath>,
    /// Recorded entries the merge removes. Their home files stay.
    pub forget: Vec<HomePath>,
    /// The paths in `forget` of entries forgotten without a question whose home files read and
    /// differ from the content recorded at the last sync, and that no entry of the predicted merge
    /// has, ignoring ASCII case.
    pub forget_edited: BTreeSet<HomePath>,
    /// The conflicting entries, in the order they were asked about.
    pub resolved: Vec<Resolved>,
    /// The commits the sync pushes to the remote branch (`ahead`), counting the commit of the sent
    /// files and the merge commit, and the commits it takes from the remote branch (`behind`).
    /// `None` when the remote branch has no commits.
    pub divergence: Option<Divergence>,
}

impl SyncPlan {
    /// Whether the user is asked before the sync goes ahead: when the plan sends, receives, forgets
    /// or resolves an entry, when it pushes or pulls a commit, or when the remote branch has no
    /// commits.
    fn needs_confirmation(&self) -> bool {
        !(self.send.is_empty()
            && self.receive.is_empty()
            && self.forget.is_empty()
            && self.resolved.is_empty()
            && self
                .divergence
                .is_some_and(|d| d.ahead == 0 && d.behind == 0))
    }
}

/// How a sync ended, other than with an error.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncOutcome {
    /// Nothing to send or receive. Nothing was asked.
    UpToDate,
    Synced(SyncPlan),
    /// The user cancelled. Nothing was committed or written.
    Cancelled,
    /// git could not merge files that are not entries. The merge was aborted; a local commit made
    /// by this sync stays and nothing was pushed.
    NonEntryConflict,
}

/// Everything an operation needs that does not change during a run. Holding a `Ctx` means holding
/// the lock on the data repository.
#[derive(Debug)]
pub struct Ctx {
    env: Env,
    paths: Paths,
    git: Git,
    machine_name: MachineName,
    kdf: KdfParams,
    merge_undone: bool,
    _lock: Lock,
}

impl Ctx {
    /// Locks the data repository in the home directory of `env`, undoes a merge an earlier run
    /// left unfinished and refuses any other git operation in progress there, reads this machine's
    /// name and parses the local `kumo.toml`, which must be in a format this build reads, in that
    /// order. `kdf` is used only to create a new data key, and `running` stops the network git
    /// commands. [`Error::Locked`] while another run holds the lock.
    pub fn open(env: &Env, kdf: KdfParams, running: &Running) -> Result<Self> {
        let paths = env.paths();
        let lock = Lock::acquire(&paths.lock)?;
        let git = Git::new(&paths.data_repo, &env.git_env);
        let merge_undone = merge::recover(&git, &paths.merge_marker)?;
        let machine_name = Config::load(&paths.config)?
            .ok_or(Error::MachineNotSet)?
            .machine;
        Manifest::load(&paths.data_repo.join(MANIFEST_FILE))?;
        let mut ctx = Self::new(env.clone(), kdf, machine_name, lock, running);
        ctx.merge_undone = merge_undone;
        Ok(ctx)
    }

    /// Whether [`Ctx::open`] undid a merge an earlier run left unfinished.
    pub fn merge_undone(&self) -> bool {
        self.merge_undone
    }

    /// `lock` must be held on the lock file that is, or is about to be renamed to, the lock of the
    /// data repository in the home directory of `env`.
    pub(crate) fn new(
        env: Env,
        kdf: KdfParams,
        machine_name: MachineName,
        lock: Lock,
        running: &Running,
    ) -> Self {
        let paths = env.paths();
        Self {
            git: Git::new(&paths.data_repo, &env.git_env).with_running(running),
            paths,
            env,
            machine_name,
            kdf,
            merge_undone: false,
            _lock: lock,
        }
    }

    pub fn env(&self) -> &Env {
        &self.env
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn machine_name(&self) -> &MachineName {
        &self.machine_name
    }

    /// Uses `name` from now on; the caller saves it in config.toml first.
    pub(crate) fn set_machine_name(&mut self, name: MachineName) {
        self.machine_name = name;
    }

    pub fn kdf(&self) -> KdfParams {
        self.kdf
    }

    /// git on the data repository.
    pub fn git(&self) -> &Git {
        &self.git
    }
}

/// What a run has learned so far: the store keys of one data key, once its passphrase has been
/// given or the key created.
#[derive(Debug, Default)]
pub struct Session {
    keys: Option<(KeyId, StoreKeys)>,
}

impl Session {
    /// The store keys of `sealed_key`, asking for the passphrase unless keys with the same key id
    /// are already known. `None` when the user cancels; [`Error::WrongPassphrase`] after
    /// `PASSPHRASE_ATTEMPTS` wrong ones.
    pub fn unlock(
        &mut self,
        sealed_key: &SealedKey,
        prompts: &mut dyn Prompts,
    ) -> Result<Option<&StoreKeys>> {
        let known = matches!(&self.keys, Some((id, _)) if *id == sealed_key.key_id());
        if !known {
            let Some(keys) = ask_passphrase(sealed_key, prompts)? else {
                return Ok(None);
            };
            self.keys = Some((sealed_key.key_id(), keys));
        }
        Ok(self.keys.as_ref().map(|(_, keys)| keys))
    }

    /// Remembers the store keys of a data key created in this run. `keys` must be derived from the
    /// data key `key_id` names.
    pub(crate) fn remember_store_keys(&mut self, key_id: KeyId, keys: StoreKeys) {
        self.keys = Some((key_id, keys));
    }
}

fn ask_passphrase(sealed_key: &SealedKey, prompts: &mut dyn Prompts) -> Result<Option<StoreKeys>> {
    for attempt in 0..PASSPHRASE_ATTEMPTS {
        let Some(passphrase) = prompts.passphrase(attempt > 0) else {
            return Ok(None);
        };
        match sealed_key.open(&passphrase) {
            Ok(data_key) => return Ok(Some(StoreKeys::derive(&data_key))),
            Err(Error::WrongPassphrase) => {}
            Err(e) => return Err(e),
        }
    }
    Err(Error::WrongPassphrase)
}

/// Asks for a new passphrase and seals a new data key with it, then checks that the sealed key
/// opens again. `None` when the user cancels.
pub fn new_sealed_key(
    kdf: KdfParams,
    prompts: &mut dyn Prompts,
) -> Result<Option<(SealedKey, StoreKeys)>> {
    let Some(passphrase) = prompts.new_passphrase() else {
        return Ok(None);
    };
    if passphrase.expose_secret().is_empty() {
        return Err(Error::EmptyPassphrase);
    }
    let (sealed_key, data_key) = SealedKey::create(&passphrase, kdf)?;
    let reopened = sealed_key
        .open(&passphrase)
        .map_err(|_| Error::SelfCheckFailed("sealed key"))?;
    if reopened.as_bytes() != data_key.as_bytes() {
        return Err(Error::SelfCheckFailed("sealed key"));
    }
    Ok(Some((sealed_key, StoreKeys::derive(&data_key))))
}

/// The sealed key in the `kumo.toml` of `commit`, which must be in a format this build reads.
pub(crate) fn sealed_key_at(git: &Git, commit: &CommitId) -> Result<Option<SealedKey>> {
    let bytes = git
        .show_file(commit, MANIFEST_FILE)?
        .ok_or(Error::NotADataRepo)?;
    Ok(Manifest::from_toml(&bytes)?.sealed_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plan_in_step_with_the_remote_needs_no_confirmation() {
        let with = |ahead, behind| SyncPlan {
            divergence: Some(Divergence { ahead, behind }),
            ..SyncPlan::default()
        };
        assert!(!with(0, 0).needs_confirmation());
        assert!(with(1, 0).needs_confirmation());
        assert!(with(0, 1).needs_confirmation());
        assert!(
            SyncPlan::default().needs_confirmation(),
            "no remote commits"
        );
        let sending = SyncPlan {
            send: vec!["~/.a".parse().unwrap()],
            ..with(0, 0)
        };
        assert!(sending.needs_confirmation());
    }
}

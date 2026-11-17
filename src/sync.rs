//! What every operation on the data repository shares (the run context, the session, the
//! questions asked of the user and creating a data key), and the sync.

mod apply;
pub mod commit;
mod detect;
mod run;
mod status;

use secrecy::ExposeSecret;

pub use run::run_sync;
pub use status::{RepoStatus, status};

use crate::config::{Config, MachineName};
use crate::crypto::kdf::KdfParams;
use crate::crypto::sealed::SealedKey;
use crate::crypto::{KeyId, SecretString, StoreKeys};
use crate::data::MANIFEST_FILE;
use crate::data::manifest::Manifest;
use crate::env::{Env, Paths};
use crate::fs::home::HomePath;
use crate::fs::lock::Lock;
use crate::git::{CommitId, Divergence, Git};
use crate::{Error, Result};

/// Times the passphrase is asked for before giving up.
const PASSPHRASE_ATTEMPTS: usize = 3;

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
    /// Commits on each side, when the data repository and the remote differ.
    pub divergence: Option<Divergence>,
}

impl SyncPlan {
    fn is_empty(&self) -> bool {
        self.send.is_empty()
            && self.receive.is_empty()
            && self.forget.is_empty()
            && self.divergence.is_none()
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
    /// The paths of entries whose home files changed both here and on the remote, or that this
    /// machine and the remote committed differently. Nothing was committed, written or pushed.
    LocalConflicts(Vec<HomePath>),
    /// git could not merge the remote. The merge was aborted; a local commit made by this sync
    /// stays and nothing was pushed.
    MergeConflict,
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
    _lock: Lock,
}

impl Ctx {
    /// Locks the data repository in the home directory of `env`, refuses a git operation in
    /// progress there, reads this machine's name and parses the local `kumo.toml`, which must be in
    /// a format this build reads, in that order. `kdf` is used only to create a new data key.
    /// [`Error::Locked`] while another run holds the lock.
    pub fn open(env: &Env, kdf: KdfParams) -> Result<Self> {
        let paths = env.paths();
        let lock = Lock::acquire(&paths.lock)?;
        let git = Git::new(&paths.data_repo, &env.git_env);
        if let Some(operation) = git.operation_in_progress()? {
            return Err(Error::OperationInProgress(operation));
        }
        let machine_name = Config::load(&paths.config)?
            .ok_or(Error::MachineNotSet)?
            .machine;
        Manifest::load(&paths.data_repo.join(MANIFEST_FILE))?;
        Ok(Self::new(env.clone(), kdf, machine_name, lock))
    }

    /// `lock` must be held on the lock file that is, or is about to be renamed to, the lock of the
    /// data repository in the home directory of `env`.
    pub(crate) fn new(env: Env, kdf: KdfParams, machine_name: MachineName, lock: Lock) -> Self {
        let paths = env.paths();
        Self {
            git: Git::new(&paths.data_repo, &env.git_env),
            paths,
            env,
            machine_name,
            kdf,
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
    Ok(Manifest::from_toml_bytes(&bytes)?.sealed_key)
}

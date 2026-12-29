//! What every operation on the data repository shares (the run context, the session, the
//! questions asked of the user and creating a data key), and the sync.

mod apply;
mod backup;
pub mod commit;
mod detect;
mod diff3;
mod layout;
mod merge;
mod run;
pub mod safety;
mod status;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use secrecy::ExposeSecret;

pub(crate) use diff3::MAX_COMPARED_BYTES;
pub(crate) use layout::{
    MAX_TOP_TREE_BYTES, byte_size, check_encoded, check_entry_count, check_entry_file,
    check_store_total, read_upstream,
};
pub use run::run_sync;
use safety::SecretWarning;
pub use status::{RepoStatus, status, tracked_entries};
pub(crate) use status::{Tracked, TrackedEntry, tracked_at, tracked_entry_at};

use crate::config::{Config, MachineName};
use crate::crypto::kdf::KdfParams;
use crate::crypto::sealed::SealedKey;
use crate::crypto::{SecretString, StoreKeys};
use crate::data::MANIFEST_FILE;
use crate::data::entry::{Encryption, Entry};
use crate::data::manifest::Manifest;
use crate::env::{Env, Paths};
use crate::fs::home::HomePath;
use crate::fs::lock::Lock;
use crate::fs::{Permissions, root};
use crate::git::{Divergence, Git};
use crate::proc::Running;
use crate::{Error, Result};

/// Times the passphrase is asked for before giving up.
const PASSPHRASE_ATTEMPTS: usize = 3;

/// The fewest characters (Unicode scalar values) a new passphrase may have.
pub const MIN_PASSPHRASE_CHARS: usize = 12;

/// The [`Error::InvalidManifest`] reason for entries without a sealed key.
pub(crate) const NO_SEALED_KEY: &str = "entries exist but there is no sealed key";

/// Questions the engine asks the user, and what it tells the user meanwhile. A `None` answer, or
/// `false` from `confirm` or `remove_files`, means the user cancelled.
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
    /// Whether to remove `files`, the only files of a remote without kumo data, and set it up.
    fn remove_files(&mut self, files: &[String]) -> bool;
    /// Tells the user, without a question, that the remote may be public: whether it is could not
    /// be checked.
    fn visibility_unknown(&mut self);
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
    /// Whether this is a home conflict of an entry this machine has synced nothing of at its path.
    pub first_sync: bool,
    /// For a repository conflict of an entry this machine removed, the home file at the path of
    /// the remote's version, to compare that version with; `None` without one, and for any other
    /// conflict. Choosing a side does not read it.
    pub home_file: Option<Vec<u8>>,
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
            .field("first_sync", &self.first_sync)
            .field("home_file_len", &self.home_file.as_ref().map(Vec::len))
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
}

/// A conflicting entry whose two versions were merged line by line without a question.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Merged {
    pub path: HomePath,
    /// The kind of conflict the entry had.
    pub kind: ConflictKind,
}

/// An entry the merge leaves with weaker encryption than this machine's `HEAD` had or, for a
/// repository conflict, than the upstream's version has: `before` encrypts content that `after`
/// does not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Weakened {
    pub path: HomePath,
    pub before: Encryption,
    pub after: Encryption,
}

/// A home file to send that leaves readable on the remote what one of its baselines did not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Exposed {
    pub path: HomePath,
    /// Never empty.
    pub warning: SecretWarning,
}

/// The permissions a write in [`SyncPlan::receive`] or [`SyncPlan::merged`] gives a home file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Incoming {
    /// The home file's permissions when its entry was judged; `None` when it did not exist.
    pub before: Option<Permissions>,
    pub after: Permissions,
}

/// What a sync is about to do.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SyncPlan {
    /// Home files whose content is pushed: committed by this sync, or already in `HEAD`.
    pub send: Vec<HomePath>,
    /// Home files written with content from the remote.
    pub receive: Vec<HomePath>,
    /// What each write of `receive` or of `merged` does to the permissions of its home file, by
    /// path.
    pub incoming: BTreeMap<HomePath, Incoming>,
    /// Recorded entries the merge removes. Their home files stay.
    pub forget: Vec<HomePath>,
    /// The paths in `forget` of entries forgotten without a question whose home files read and
    /// differ from the content recorded at the last sync, and that no entry of the predicted merge
    /// has, ignoring ASCII case.
    pub forget_edited: BTreeSet<HomePath>,
    /// The conflicting entries asked about, in that order.
    pub resolved: Vec<Resolved>,
    /// The entries of the predicted merge that `HEAD` does not have but an earlier commit of this
    /// machine's history did, whose home files already hold the merged content, in the order of
    /// their paths. They are tracked again without writing their home files.
    pub tracked_again: Vec<HomePath>,
    /// The conflicting entries merged without a question, in the order of their paths. They are in
    /// neither `send` nor `receive`; a merge that writes the home file has its permissions in
    /// `incoming`, and a merge that is committed counts as a sent file in `divergence` and
    /// `exposed`.
    pub merged: Vec<Merged>,
    /// The commits the sync pushes to the remote branch (`ahead`), counting the commit of the sent
    /// files and the merge commit, and the commits it takes from the remote branch (`behind`).
    /// `None` when the remote has no branches.
    pub divergence: Option<Divergence>,
    /// The entries of the merge whose encryption it weakens, in the order of their paths.
    pub weakened: Vec<Weakened>,
    /// The home files to send that leave readable on the remote a secret one of their baselines
    /// did not, in the order of their paths.
    pub exposed: Vec<Exposed>,
}

impl SyncPlan {
    /// Whether the user is asked before the sync goes ahead: when the plan sends, receives,
    /// forgets, resolves, merges or tracks again an entry, when it weakens the encryption of an
    /// entry, when it pushes or pulls a commit, or when the remote has no branches.
    fn needs_confirmation(&self) -> bool {
        !(self.send.is_empty()
            && self.receive.is_empty()
            && self.forget.is_empty()
            && self.resolved.is_empty()
            && self.tracked_again.is_empty()
            && self.merged.is_empty()
            && self.weakened.is_empty()
            && self
                .divergence
                .is_some_and(|d| d.ahead == 0 && d.behind == 0))
    }
}

/// The home files one sync copied before replacing them, in one folder of
/// [`Paths::backups`](crate::env::Paths::backups).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BackupReport {
    /// The folder's name, such as `20231114T221320Z` or `20231114T221320Z-2`.
    pub folder: String,
    /// Never 0.
    pub count: usize,
}

/// A sync that ended with `error`, with the backups it had made before.
#[derive(Debug)]
pub struct SyncFailure {
    pub error: Error,
    pub backups: Option<BackupReport>,
}

impl From<Error> for Box<SyncFailure> {
    fn from(error: Error) -> Self {
        Box::new(SyncFailure {
            error,
            backups: None,
        })
    }
}

/// How a sync ended, other than with an error.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncOutcome {
    /// Nothing to send or receive. Nothing was asked.
    UpToDate,
    Synced {
        plan: Box<SyncPlan>,
        /// `None` when no home file was replaced.
        backups: Option<BackupReport>,
    },
    /// The user cancelled. Nothing was committed or written.
    Cancelled,
    /// git could not merge files that are not entries. The merge was aborted; a local commit made
    /// by this sync stays and nothing was pushed.
    NonEntryConflict,
}

/// Everything an operation needs that does not change during a run. Holding a `Ctx` means holding
/// the lock on `~/.kumo`.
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
    /// Checks that the data repository in the home directory of `env` is one
    /// ([`ensure_data_repo`]), locks `~/.kumo`, creates what is missing there ([`root::create`]),
    /// removes temporary files that earlier runs left ([`root::clean_tmp`]), undoes a merge an
    /// earlier run left unfinished and refuses any other git operation in progress in the data
    /// repository, reads this machine's name and parses the local `kumo.toml`, which must be in a
    /// format this build reads, in that order. `kdf` is used only to create a new data key, and
    /// `running` stops the network git commands. [`Error::Locked`] while another run holds the
    /// lock.
    pub fn open(env: &Env, kdf: KdfParams, running: &Running) -> Result<Self> {
        let paths = env.paths();
        ensure_data_repo(&paths.repo)?;
        let lock = Lock::acquire(&paths.lock)?;
        root::create(&paths)?;
        root::clean_tmp(&paths, env.now());
        let git = Git::new(&paths.repo, &env.git_env);
        let merge_undone = merge::recover(&git, &paths.merge)?;
        let machine_name = Config::load(&paths.config)?
            .ok_or(Error::MachineNotSet)?
            .machine;
        Manifest::load(&paths.repo.join(MANIFEST_FILE))?;
        let mut ctx = Self::new(env.clone(), kdf, machine_name, lock, running);
        ctx.merge_undone = merge_undone;
        Ok(ctx)
    }

    /// Whether [`Ctx::open`] undid a merge an earlier run left unfinished.
    pub fn merge_undone(&self) -> bool {
        self.merge_undone
    }

    /// `lock` must be the one of `env`, held.
    pub(crate) fn new(
        env: Env,
        kdf: KdfParams,
        machine_name: MachineName,
        lock: Lock,
        running: &Running,
    ) -> Self {
        let paths = env.paths();
        Self {
            git: Git::new(&paths.repo, &env.git_env).with_running(running),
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
    keys: Option<(SealedKey, StoreKeys)>,
}

impl Session {
    /// The store keys of `sealed_key`, asking for the passphrase unless the keys of an equal sealed
    /// key are already known. `None` when the user cancels; [`Error::WrongPassphrase`] after
    /// `PASSPHRASE_ATTEMPTS` wrong ones.
    pub fn unlock(
        &mut self,
        sealed_key: &SealedKey,
        prompts: &mut dyn Prompts,
    ) -> Result<Option<&StoreKeys>> {
        let known = matches!(&self.keys, Some((known, _)) if known == sealed_key);
        if !known {
            let Some(keys) = ask_passphrase(sealed_key, prompts)? else {
                return Ok(None);
            };
            self.keys = Some((sealed_key.clone(), keys));
        }
        Ok(self.keys.as_ref().map(|(_, keys)| keys))
    }

    /// Remembers the store keys of a data key created in this run. `keys` must be derived from the
    /// data key `sealed_key` seals.
    pub(crate) fn remember_store_keys(&mut self, sealed_key: SealedKey, keys: StoreKeys) {
        self.keys = Some((sealed_key, keys));
    }
}

/// [`Error::LocalNotADataRepo`] unless `repo` holds both `.git` and `kumo.toml`. Writes nothing.
pub(crate) fn ensure_data_repo(repo: &Path) -> Result<()> {
    if repo.join(".git").is_dir() && repo.join(MANIFEST_FILE).is_file() {
        Ok(())
    } else {
        Err(Error::LocalNotADataRepo)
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
    if passphrase.expose_secret().chars().count() < MIN_PASSPHRASE_CHARS {
        return Err(Error::PassphraseTooShort {
            min: MIN_PASSPHRASE_CHARS,
        });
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
        let weakening = SyncPlan {
            weakened: vec![Weakened {
                path: "~/.a".parse().unwrap(),
                before: Encryption::File,
                after: Encryption::None,
            }],
            ..with(0, 0)
        };
        assert!(weakening.needs_confirmation());
        let merging = SyncPlan {
            merged: vec![Merged {
                path: "~/.a".parse().unwrap(),
                kind: ConflictKind::Home,
            }],
            ..with(0, 0)
        };
        assert!(merging.needs_confirmation());
        let tracking_again = SyncPlan {
            tracked_again: vec!["~/.a".parse().unwrap()],
            ..with(0, 0)
        };
        assert!(tracking_again.needs_confirmation());
    }
}

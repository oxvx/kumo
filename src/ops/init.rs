//! First run: clone the data repository, initializing it when the remote is empty, and name this
//! machine.

use std::path::Path;

use crate::config::{Appearance, Config, MachineName};
use crate::crypto::kdf::KdfParams;
use crate::data::manifest::Manifest;
use crate::data::{ATTRIBUTES_CONTENTS, ATTRIBUTES_FILE, MANIFEST_FILE};
use crate::env::{Env, Paths};
use crate::fs::lock::Lock;
use crate::fs::{self, PendingDir, atomic};
use crate::git::{Git, parse};
use crate::proc::Running;
use crate::state::State;
use crate::sync::commit::{INIT_SUBJECT, commit_message};
use crate::sync::{Ctx, ensure_data_repo, read_upstream};
use crate::{Error, Result};

/// Clones `url` into the data repository, names this machine `machine_name` and saves `theme`.
/// The returned [`Ctx`] holds the lock. `running` stops the network git commands.
/// Returns [`Error::CredentialsInUrl`] before making anything when an `http` or `https` URL has a
/// user name or token in it.
///
/// Everything happens in a temporary directory next to the data repository, which is renamed into
/// place only at the end: when this returns an error before the rename, nothing is left in the
/// home directory. A remote with no branches is initialized and pushed. Otherwise its `HEAD` must
/// be a branch whose commit passes the checks every commit read from the remote passes, with a
/// `kumo.toml` in a format this build reads, before any of its files is checked out, and the state
/// starts at that commit with nothing recorded.
pub fn first_run(
    env: &Env,
    kdf: KdfParams,
    url: &str,
    machine_name: MachineName,
    theme: Option<Appearance>,
    running: &Running,
) -> Result<Ctx> {
    if parse::http_url_has_user_info(url) {
        return Err(Error::CredentialsInUrl);
    }
    let paths = env.paths();
    ensure_absent(&paths.data_repo)?;
    let pending = PendingDir::create(&env.home, ".kumo-init-")?;
    let git = Git::clone_repo(url, pending.path(), &env.git_env, running)?;
    let pending_paths = Paths::of_repo(pending.path());
    let lock = Lock::acquire(&pending_paths.lock)?;
    match git.branch() {
        Err(Error::DetachedHead) => return Err(Error::RemoteDetachedHead),
        other => other?,
    };
    let (state, initialized) = match git.head()? {
        None if git.has_remote_branches()? => return Err(Error::NotADataRepo),
        None => (commit_initial(&git, &machine_name)?, true),
        Some(head) => {
            read_upstream(&git, &head)?;
            git.check_out(&head)?;
            let state = State {
                base_commit: Some(head),
                ..State::default()
            };
            (state, false)
        }
    };
    Config {
        machine: machine_name.clone(),
        theme,
    }
    .save(&pending_paths.config)?;
    state.save(&pending_paths.state)?;
    if initialized {
        git.push()?;
    }
    ensure_absent(&paths.data_repo)?;
    pending.rename_to(&paths.data_repo)?;
    Ok(Ctx::new(env.clone(), kdf, machine_name, lock, running))
}

/// Saves `machine_name` as the name of this machine in the existing data repository of `env`,
/// which must be one ([`ensure_data_repo`]), holding its lock while writing. Keeps the theme of a
/// `config.toml` that loads; a file that does not load is replaced without a theme.
pub fn name_machine(env: &Env, machine_name: MachineName) -> Result<()> {
    let paths = env.paths();
    ensure_data_repo(&paths.data_repo)?;
    let _lock = Lock::acquire(&paths.lock)?;
    let theme = Config::load(&paths.config)
        .ok()
        .flatten()
        .and_then(|config| config.theme);
    Config {
        machine: machine_name,
        theme,
    }
    .save(&paths.config)
}

/// Commits `kumo.toml` and `.gitattributes` to an empty clone and returns a state whose base is
/// that commit.
fn commit_initial(git: &Git, machine_name: &MachineName) -> Result<State> {
    let work_tree = git.work_tree();
    let manifest = Manifest::default().to_toml()?;
    atomic::write_private_replacing_links(&work_tree.join(MANIFEST_FILE), manifest.as_bytes())?;
    atomic::write_private_replacing_links(
        &work_tree.join(ATTRIBUTES_FILE),
        ATTRIBUTES_CONTENTS.as_bytes(),
    )?;
    git.stage(&[MANIFEST_FILE, ATTRIBUTES_FILE])?;
    let commit = git
        .commit(&commit_message(INIT_SUBJECT, machine_name))?
        .ok_or(Error::NothingToCommit)?;
    Ok(State {
        base_commit: Some(commit),
        ..State::default()
    })
}

fn ensure_absent(path: &Path) -> Result<()> {
    if fs::exists_no_follow(path)? {
        return Err(Error::DataRepoExists {
            path: path.to_path_buf(),
        });
    }
    Ok(())
}

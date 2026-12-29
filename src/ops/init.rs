//! First run: clone the data repository, initializing it when the remote is new, and name this
//! machine.

use std::path::Path;

use crate::config::{Appearance, Config, MachineName};
use crate::crypto::kdf::KdfParams;
use crate::data::manifest::Manifest;
use crate::data::{ATTRIBUTES_CONTENTS, ATTRIBUTES_FILE, MANIFEST_FILE};
use crate::env::{Env, Paths};
use crate::fs::lock::Lock;
use crate::fs::{PendingDir, atomic, root};
use crate::git::{CommitId, Git, ItemMode, TreeItem, parse};
use crate::ops::visibility::{self, Visibility};
use crate::proc::Running;
use crate::state::State;
use crate::sync::commit::{INIT_SUBJECT, commit_message};
use crate::sync::{Ctx, MAX_TOP_TREE_BYTES, Prompts, ensure_data_repo, read_upstream};
use crate::{Error, Result};

/// The names of the files that hosts offer to add to a new repository.
const STARTER_FILES: [&str; 6] = [
    "README",
    "README.md",
    "LICENSE",
    "LICENSE.md",
    "LICENSE.txt",
    ".gitignore",
];

/// Clones `url` into the data repository, names this machine `machine_name` and saves `theme`.
/// The returned [`Ctx`] holds the lock. `running` stops the commands that use the network.
/// Returns, before making anything, [`Error::CredentialsInUrl`] when an `http` or `https` URL has a
/// user name or token in it, [`Error::DataRepoExists`] when this machine is set up, and the errors
/// of [`root::is_set_up`]. Returns [`Error::Locked`] while another kumo holds the lock, and
/// [`Error::PublicRemote`], before cloning, when anyone can read the remote.
///
/// The clone is made in the folder of temporary files and renamed to [`Paths::repo`] only at the
/// end: when this returns an error or `None` before the rename, the clone is removed and this
/// machine is not set up. The lock is held from before the clone is made. A remote with no branches
/// is initialized and pushed. So is a remote that has only [`starter_files`], in a commit that
/// removes them, once `prompts` agrees; `None` when it does not. Otherwise its `HEAD` must be a
/// branch whose commit passes the checks every commit read from the remote passes, with a
/// `kumo.toml` in a format this build reads, before any of its files is checked out, and the state
/// starts at that commit with nothing recorded.
pub fn first_run(
    env: &Env,
    kdf: KdfParams,
    url: &str,
    machine_name: MachineName,
    theme: Option<Appearance>,
    running: &Running,
    prompts: &mut dyn Prompts,
) -> Result<Option<Ctx>> {
    if parse::http_url_has_user_info(url) {
        return Err(Error::CredentialsInUrl);
    }
    let paths = env.paths();
    ensure_not_set_up(&paths)?;
    root::create(&paths)?;
    let lock = Lock::acquire(&paths.lock)?;
    // Another kumo may have finished its first run before the lock was held.
    ensure_not_set_up(&paths)?;
    root::clean_tmp(&paths, env.now());
    let visibility = visibility::check(env, url, running)?;
    if visibility == Visibility::Public {
        return Err(Error::PublicRemote);
    }
    let pending = PendingDir::create(&paths.tmp, root::CLONE_PREFIX)?;
    let git = Git::clone_repo(url, pending.path(), &env.git_env, running)?;
    if visibility == Visibility::Unknown {
        prompts.visibility_unknown();
    }
    match git.branch() {
        Err(Error::DetachedHead) => return Err(Error::RemoteDetachedHead),
        other => other?,
    };
    let (state, initialized) = match git.head()? {
        None if !git.remote_branches()?.is_empty() => return Err(Error::NotADataRepo),
        None => (commit_initial(&git, &machine_name, &paths.tmp)?, true),
        Some(head) => match starter_files(&git, &head)? {
            Some(files) if !prompts.remove_files(&files) => return Ok(None),
            // The index of the clone is empty, so the commit holds only the files kumo adds.
            Some(_) => (commit_initial(&git, &machine_name, &paths.tmp)?, true),
            None => {
                read_upstream(&git, &head)?;
                git.check_out(&head)?;
                let state = State {
                    base_commit: Some(head),
                    ..State::default()
                };
                (state, false)
            }
        },
    };
    state.save(&paths.with_repo(pending.path()))?;
    if initialized {
        git.push()?;
    }
    Config {
        machine: machine_name.clone(),
        theme,
    }
    .save(&paths)?;
    // The rename replaces an empty folder, and one may have been made there without the lock.
    ensure_not_set_up(&paths)?;
    pending.rename_to(&paths.repo)?;
    Ok(Some(Ctx::new(
        env.clone(),
        kdf,
        machine_name,
        lock,
        running,
    )))
}

/// The files of `head`, the `HEAD` of a clone, when the remote looks as it does right after a host
/// made it: one branch and no tag, the files of the branch are regular files named in
/// [`STARTER_FILES`], at least one, and its history changes no other path. `None` otherwise. Asks
/// the remote only when the files and the history are such.
fn starter_files(git: &Git, head: &CommitId) -> Result<Option<Vec<String>>> {
    let sizes = git.tree_sizes(&[format!("{head}^{{tree}}")])?;
    if sizes
        .iter()
        .flatten()
        .any(|&size| size > MAX_TOP_TREE_BYTES)
    {
        return Ok(None);
    }
    let top = git.list_top(head)?;
    let is_starter = |item: &TreeItem| {
        item.mode == ItemMode::Regular && STARTER_FILES.contains(&item.name.as_str())
    };
    if top.is_empty()
        || !top.iter().all(is_starter)
        || git.other_paths_in_history(&STARTER_FILES)?
        || !git.is_only_remote_branch(&git.branch()?)?
    {
        return Ok(None);
    }
    Ok(Some(top.into_iter().map(|item| item.name).collect()))
}

/// Saves `machine_name` as the name of this machine in the existing data repository of `env`,
/// which must be one ([`ensure_data_repo`]), holding its lock while writing. Keeps the theme of a
/// `config.toml` that loads; a file that does not load is replaced without a theme.
pub fn name_machine(env: &Env, machine_name: MachineName) -> Result<()> {
    let paths = env.paths();
    ensure_data_repo(&paths.repo)?;
    let _lock = Lock::acquire(&paths.lock)?;
    let theme = Config::load(&paths.config)
        .ok()
        .flatten()
        .and_then(|config| config.theme);
    Config {
        machine: machine_name,
        theme,
    }
    .save(&paths)
}

/// Commits `kumo.toml` and `.gitattributes`, and nothing else, to a clone with an empty index and
/// returns a state whose base is that commit. `tmp` is the folder of temporary files.
fn commit_initial(git: &Git, machine_name: &MachineName, tmp: &Path) -> Result<State> {
    let manifest = Manifest::default().to_toml()?;
    for (file, contents) in [
        (MANIFEST_FILE, manifest.as_str()),
        (ATTRIBUTES_FILE, ATTRIBUTES_CONTENTS),
    ] {
        let path = git.work_tree().join(file);
        atomic::write_private_replacing_links(&path, contents.as_bytes(), tmp)?;
    }
    git.stage(&[MANIFEST_FILE, ATTRIBUTES_FILE])?;
    let commit = git
        .commit(&commit_message(INIT_SUBJECT, machine_name))?
        .ok_or(Error::NothingToCommit)?;
    Ok(State {
        base_commit: Some(commit),
        ..State::default()
    })
}

fn ensure_not_set_up(paths: &Paths) -> Result<()> {
    if root::is_set_up(paths)? {
        return Err(Error::DataRepoExists {
            path: paths.repo.clone(),
        });
    }
    Ok(())
}

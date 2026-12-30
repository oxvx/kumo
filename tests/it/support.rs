//! Machines and remotes for integration tests. Everything lives in temporary directories, and
//! git never reads the developer's configuration.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

use kumo::config::Appearance;
use kumo::crypto::kdf::KdfParams;
use kumo::crypto::{ContentHash, SecretString};
use kumo::data::entry::{Encryption, EntryId};
use kumo::data::syntax::{Secrets, Syntax};
use kumo::env::{Clock, Env};
use kumo::fs::home::HomePath;
use kumo::fs::root::is_set_up;
use kumo::git::{CommitId, Divergence, Git};
use kumo::ops::files::{Changes, NewFile, apply};
use kumo::ops::init::{first_run, name_machine};
use kumo::proc::Running;
use kumo::state::State;
use kumo::sync::{
    BackupReport, Choice, Conflict, Ctx, Prompts, Session, SyncFailure, SyncOutcome, SyncPlan,
    run_sync,
};
use tempfile::TempDir;

/// Changes the encryption of entry `id` to `to` and commits it.
pub fn convert_to(ctx: &Ctx, id: EntryId, to: &Encryption) {
    kumo::ops::convert::convert(
        ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new([pass()]),
        id,
        to,
    )
    .unwrap()
    .unwrap();
}

/// Scrypt parameters far below the production minimum.
pub fn test_kdf() -> KdfParams {
    KdfParams::new(4, 8, 1).unwrap()
}

/// One expected question and its answer. A `None` reply cancels.
pub enum Answer {
    Passphrase {
        retry: bool,
        reply: Option<&'static str>,
    },
    NewPassphrase(Option<&'static str>),
    Confirm(bool),
    /// Runs the closure while the confirmation is asked, then answers.
    ConfirmAfter(Box<dyn FnOnce()>, bool),
    /// Expects a conflict at `~/<rel>`.
    Choose(&'static str, Option<Choice>),
    /// Passes the conflict to the closure, then answers.
    Inspect(Box<dyn FnOnce(&Conflict)>, Option<Choice>),
    /// Runs the closure while the passphrase is asked for the first time, then answers with
    /// [`PASSPHRASE`].
    PassAfter(Box<dyn FnOnce()>),
    /// Expects to be asked to remove these files.
    RemoveFiles(&'static [&'static str], bool),
    /// Runs the closure while asked to remove any files, then agrees.
    RemoveAfter(Box<dyn FnOnce()>),
    /// Expects to be told that the visibility of the remote is unknown.
    VisibilityUnknown,
}

/// Answers questions from a script. Panics on a question that is not the next one in the script,
/// and when dropped with answers left over.
pub struct ScriptedPrompts {
    answers: VecDeque<Answer>,
}

impl ScriptedPrompts {
    pub fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        Self {
            answers: answers.into_iter().collect(),
        }
    }

    fn next(&mut self, question: &str) -> Answer {
        self.answers
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected question: {question}"))
    }
}

impl Prompts for ScriptedPrompts {
    fn passphrase(&mut self, retry: bool) -> Option<SecretString> {
        match self.next("passphrase") {
            Answer::Passphrase {
                retry: expected,
                reply,
            } => {
                assert_eq!(retry, expected, "retry flag of the passphrase question");
                reply.map(SecretString::from)
            }
            Answer::PassAfter(during) => {
                assert!(!retry, "retry flag of the passphrase question");
                during();
                Some(SecretString::from(PASSPHRASE))
            }
            _ => panic!("asked for the passphrase"),
        }
    }

    fn new_passphrase(&mut self) -> Option<SecretString> {
        match self.next("new passphrase") {
            Answer::NewPassphrase(reply) => reply.map(SecretString::from),
            _ => panic!("asked for a new passphrase"),
        }
    }

    fn confirm(&mut self, _plan: &SyncPlan) -> bool {
        match self.next("confirm") {
            Answer::Confirm(reply) => reply,
            Answer::ConfirmAfter(during, reply) => {
                during();
                reply
            }
            _ => panic!("asked to confirm"),
        }
    }

    fn choose(&mut self, conflict: &Conflict) -> Option<Choice> {
        match self.next(&format!("choose {}", conflict.path())) {
            Answer::Choose(rel, choice) => {
                assert_eq!(*conflict.path(), home_path(rel), "conflicting path");
                choice
            }
            Answer::Inspect(inspect, choice) => {
                inspect(conflict);
                choice
            }
            _ => panic!("asked to choose {}", conflict.path()),
        }
    }

    fn remove_files(&mut self, files: &[String]) -> bool {
        match self.next(&format!("remove {files:?}")) {
            Answer::RemoveFiles(expected, reply) => {
                assert_eq!(files, expected);
                reply
            }
            Answer::RemoveAfter(during) => {
                during();
                true
            }
            _ => panic!("asked to remove {files:?}"),
        }
    }

    fn visibility_unknown(&mut self) {
        match self.next("visibility unknown") {
            Answer::VisibilityUnknown => {}
            _ => panic!("told that the visibility is unknown"),
        }
    }
}

impl Drop for ScriptedPrompts {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(
                self.answers.is_empty(),
                "{} scripted answers were not asked for",
                self.answers.len()
            );
        }
    }
}

/// Variables that would point git at another repository; a subset of those `kumo::git` removes.
const REPO_ENV_VARS: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_CONFIG_PARAMETERS",
];

/// Runs git for test setup and inspection, with `input` on its standard input when given.
fn git_output(
    cwd: &Path,
    env: &[(OsString, OsString)],
    args: &[&str],
    input: Option<&[u8]>,
) -> Output {
    let mut cmd = Command::new("git");
    for var in REPO_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.envs(env.iter().map(|(key, value)| (key, value)))
        .args(args)
        .current_dir(cwd);
    let Some(input) = input else {
        return cmd.output().expect("run git");
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run git");
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    // Write errors are ignored: git reports its own failure.
    let writer = std::thread::spawn(move || stdin.write_all(&input).ok());
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap();
    out
}

/// The standard output of `out`, from `git args`. Panics unless git succeeded.
fn succeeded(out: Output, args: &[&str]) -> Vec<u8> {
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// Runs git for test setup and inspection. Panics unless it succeeds.
pub fn run_git(cwd: &Path, env: &[(OsString, OsString)], args: &[&str]) -> Vec<u8> {
    succeeded(git_output(cwd, env, args, None), args)
}

/// Writes `text` to `path` as a program anyone may run.
pub fn write_script(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Makes `# <comment>` the first line of `kumo.toml` in the work tree `work`, in place of the
/// comment lines it starts with. Two such edits with different comments conflict in a merge, and
/// the file stays a valid `kumo.toml`.
pub fn comment_manifest(work: &Path, comment: &str) {
    let path = work.join("kumo.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut lines = vec![format!("# {comment}")];
    lines.extend(
        text.lines()
            .skip_while(|line| line.starts_with('#'))
            .map(str::to_owned),
    );
    lines.push(String::new());
    std::fs::write(&path, lines.join("\n")).unwrap();
}

/// Git environment for a test HOME. With `identity`, git commits as that identity through
/// `user.name` and `user.email`; without it, git refuses to guess an identity.
fn git_env(home: &Path, identity: Option<(&str, &str)>) -> Vec<(OsString, OsString)> {
    let mut env: Vec<(OsString, OsString)> = vec![
        ("HOME".into(), home.into()),
        ("XDG_CONFIG_HOME".into(), home.join(".config").into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
    ];
    let config: &[(&str, &str)] = match identity {
        Some((name, email)) => &[
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", name),
            ("GIT_CONFIG_KEY_1", "user.email"),
            ("GIT_CONFIG_VALUE_1", email),
        ],
        None => &[
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.useConfigOnly"),
            ("GIT_CONFIG_VALUE_0", "true"),
        ],
    };
    for (key, value) in config {
        env.push((key.into(), value.into()));
    }
    env
}

/// Adds `key = value` to the configuration that `GIT_CONFIG_COUNT` gives in `env`, a list from
/// [`git_env`].
fn add_git_config(env: &mut Vec<(OsString, OsString)>, key: &str, value: &str) {
    let count = env
        .iter_mut()
        .find(|(name, _)| name == "GIT_CONFIG_COUNT")
        .unwrap();
    let index: usize = count.1.to_str().unwrap().parse().unwrap();
    count.1 = (index + 1).to_string().into();
    env.push((format!("GIT_CONFIG_KEY_{index}").into(), key.into()));
    env.push((format!("GIT_CONFIG_VALUE_{index}").into(), value.into()));
}

/// A bare repository on branch `main`, standing in for the user's remote.
pub struct Remote {
    _dir: TempDir,
    path: PathBuf,
    env: Vec<(OsString, OsString)>,
}

impl Remote {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote.git");
        let env = git_env(dir.path(), None);
        run_git(
            dir.path(),
            &env,
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                path.to_str().unwrap(),
            ],
        );
        Self {
            _dir: dir,
            path,
            env,
        }
    }

    pub fn url(&self) -> &str {
        self.path.to_str().unwrap()
    }

    /// The commit `branch` points to.
    pub fn branch_tip(&self, branch: &str) -> CommitId {
        let rev = format!("refs/heads/{branch}");
        self.run_git(&["rev-parse", "--verify", &rev])
            .trim_end()
            .parse()
            .unwrap()
    }

    /// Runs git in the bare repository for setup or inspection.
    pub fn run_git(&self, args: &[&str]) -> String {
        String::from_utf8(run_git(&self.path, &self.env, args)).unwrap()
    }

    /// The bytes of `path` at commit `at`.
    pub fn show(&self, at: &CommitId, path: &str) -> Vec<u8> {
        let object = format!("{}:{path}", at.as_str());
        run_git(&self.path, &self.env, &["show", &object])
    }

    /// Makes the remote refuse every push with a pre-receive hook that writes nothing.
    pub fn reject_pushes(&self) {
        self.run_on_push("exit 1");
    }

    /// Makes the remote run the shell commands `script` as its pre-receive hook on every push,
    /// which it accepts when they exit with 0.
    pub fn run_on_push(&self, script: &str) {
        let hook = self.path.join("hooks/pre-receive");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The bare repository.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Undoes [`Remote::reject_pushes`].
    pub fn accept_pushes(&self) {
        std::fs::remove_file(self.path.join("hooks/pre-receive")).unwrap();
    }

    /// Commits whatever `change` does to a fresh clone and pushes it to `main`. A change that
    /// must outlive the borrow of the remote calls [`push_change`] with the URL instead.
    pub fn edit(&self, change: impl FnOnce(&Path)) {
        push_change(self.url(), change);
    }

    /// Moves `main` to `id`, as a force push would.
    pub fn reset_branch(&self, id: &CommitId) {
        self.run_git(&["update-ref", "refs/heads/main", id.as_str()]);
    }

    /// Runs git with `input` on its standard input in the bare repository; its output line.
    fn run_git_input(&self, args: &[&str], input: &[u8]) -> String {
        let out = succeeded(git_output(&self.path, &self.env, args, Some(input)), args);
        String::from_utf8(out).unwrap().trim_end().to_owned()
    }

    /// Writes `bytes` as a blob; its id.
    pub fn write_blob(&self, bytes: &[u8]) -> String {
        self.run_git_input(&["hash-object", "-w", "--stdin"], bytes)
    }

    /// Writes each of `blobs` as a blob with one git command; their ids, in the same order.
    pub fn write_blobs(&self, blobs: &[Vec<u8>]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let mut paths = String::new();
        for (n, bytes) in blobs.iter().enumerate() {
            let path = dir.path().join(n.to_string());
            std::fs::write(&path, bytes).unwrap();
            paths.push_str(path.to_str().unwrap());
            paths.push('\n');
        }
        let args = ["hash-object", "-w", "--stdin-paths"];
        let out = self.run_git_input(&args, paths.as_bytes());
        let ids: Vec<String> = out.lines().map(str::to_owned).collect();
        assert_eq!(ids.len(), blobs.len());
        ids
    }

    /// Writes a tree object of `items` as they are, even when a name appears twice or a mode does
    /// not match the type of its object; its id. The items are sorted as git sorts them.
    pub fn write_tree(&self, items: &[RawTreeItem]) -> String {
        let mut sorted: Vec<&RawTreeItem> = items.iter().collect();
        let key = |item: &RawTreeItem| {
            let mut key = item.name.clone().into_bytes();
            if item.mode == "40000" {
                key.push(b'/');
            }
            key
        };
        sorted.sort_by_key(|item| key(item));
        let mut raw = Vec::new();
        for item in sorted {
            raw.extend(format!("{} {}\0", item.mode, item.name).bytes());
            raw.extend(hex_bytes(&item.id));
        }
        let args = ["hash-object", "-t", "tree", "-w", "--stdin", "--literally"];
        self.run_git_input(&args, &raw)
    }

    /// The items of the tree `rev` names.
    pub fn tree_of(&self, rev: &str) -> Vec<RawTreeItem> {
        self.run_git(&["ls-tree", "-z", rev])
            .split_terminator('\0')
            .map(|record| {
                let (info, name) = record.split_once('\t').unwrap();
                let fields: Vec<&str> = info.split(' ').collect();
                RawTreeItem::new(fields[0].trim_start_matches('0'), fields[2], name)
            })
            .collect()
    }

    /// Moves `main` to a commit on it whose top level is that of `main` after `change`, as a push
    /// would.
    pub fn commit_top(&self, change: impl FnOnce(&Remote, &mut Vec<RawTreeItem>)) -> CommitId {
        let mut top = self.tree_of("main");
        change(self, &mut top);
        let tree = self.write_tree(&top);
        self.commit_tree(&tree)
    }

    /// Commits the tree `tree` on `main` and moves `main` to it, as a push would.
    pub fn commit_tree(&self, tree: &str) -> CommitId {
        let parent = self.branch_tip("main");
        self.commit_tree_on(&[&parent], tree)
    }

    /// Commits the tree `tree` with the parents `parents` and moves `main` to it, as a force push
    /// would.
    pub fn commit_tree_on(&self, parents: &[&CommitId], tree: &str) -> CommitId {
        let mut args = vec![
            "-c",
            "user.name=Test Other",
            "-c",
            "user.email=test.other@example.com",
            "commit-tree",
            "-m",
            "Edit",
        ];
        args.extend(parents.iter().flat_map(|parent| ["-p", parent.as_str()]));
        args.push(tree);
        let commit: CommitId = self.run_git(&args).trim_end().parse().unwrap();
        self.reset_branch(&commit);
        commit
    }
}

/// One item of a tree for [`Remote::write_tree`]: its mode as a tree object stores it (`100644`,
/// `100755`, `120000`, `40000` or `160000`), the id of its object and its name.
#[derive(Clone, Debug)]
pub struct RawTreeItem {
    pub mode: String,
    pub id: String,
    pub name: String,
}

impl RawTreeItem {
    pub fn new(mode: &str, id: &str, name: &str) -> Self {
        Self {
            mode: mode.to_owned(),
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }
}

/// The item of `top` named `name`.
pub fn item_named(top: &[RawTreeItem], name: &str) -> RawTreeItem {
    top.iter().find(|item| item.name == name).unwrap().clone()
}

/// `top` with `new` in place of the items of the same name, or added.
pub fn put_item(top: &mut Vec<RawTreeItem>, new: RawTreeItem) {
    top.retain(|item| item.name != new.name);
    top.push(new);
}

/// One entry for [`set_entries`]: its id and the ids of its entry and store blobs.
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub id: String,
    pub entry_blob: String,
    pub store_blob: String,
}

/// `count` entries with the ids from `first` on, all with the entry blob `entry` and the store
/// blob `store`.
pub fn same_entries(first: u64, count: u64, entry: &str, store: &str) -> Vec<RawEntry> {
    (first..first + count)
        .map(|n| RawEntry {
            id: format!("{n:012x}"),
            entry_blob: entry.to_owned(),
            store_blob: store.to_owned(),
        })
        .collect()
}

/// `count` valid entries with the ids from `first` on, each for its own path `~/.many-<n>`, all
/// with the store blob `store`, written to `remote`.
pub fn valid_entries(remote: &Remote, first: u64, count: u64, store: &str) -> Vec<RawEntry> {
    let numbers: Vec<u64> = (first..first + count).collect();
    let files: Vec<Vec<u8>> = numbers
        .iter()
        .map(|n| {
            format!("path = \"~/.many-{n}\"\npermissions = \"0600\"\nencryption = \"file\"\n")
                .into_bytes()
        })
        .collect();
    numbers
        .iter()
        .zip(remote.write_blobs(&files))
        .map(|(n, entry_blob)| RawEntry {
            id: format!("{n:012x}"),
            entry_blob,
            store_blob: store.to_owned(),
        })
        .collect()
}

/// Makes `entries/` and `store/` of `top` hold those of the commit `keep`, when given, and
/// `added`.
pub fn set_entries(
    remote: &Remote,
    top: &mut Vec<RawTreeItem>,
    keep: Option<&str>,
    added: &[RawEntry],
) {
    for dir in ["entries", "store"] {
        let mut items = keep.map_or_else(Vec::new, |keep| remote.tree_of(&format!("{keep}:{dir}")));
        for added in added {
            items.push(match dir {
                "entries" => {
                    RawTreeItem::new("100644", &added.entry_blob, &format!("{}.toml", added.id))
                }
                _ => RawTreeItem::new("100644", &added.store_blob, &added.id),
            });
        }
        let tree = remote.write_tree(&items);
        put_item(top, RawTreeItem::new("40000", &tree, dir));
    }
}

/// Moves `main` of `m` to `commit`, fetched from its remote without the checks kumo's git makes,
/// and without changing its index or work tree.
pub fn point_main_at(m: &Machine, commit: &CommitId) {
    m.run_git(&["fetch", "--quiet", "origin"]);
    m.run_git(&["update-ref", "refs/heads/main", commit.as_str()]);
}

/// The bytes the hex digits `hex` stand for.
fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

/// Commits whatever `change` does to a fresh clone of `url` and pushes it, as another machine
/// would.
pub fn push_change(url: &str, change: impl FnOnce(&Path)) {
    let dir = tempfile::tempdir().unwrap();
    let env = git_env(dir.path(), Some(("Test Other", "test.other@example.com")));
    let work = dir.path().join("work");
    run_git(
        dir.path(),
        &env,
        &["clone", "--quiet", url, work.to_str().unwrap()],
    );
    change(&work);
    run_git(&work, &env, &["add", "-A"]);
    run_git(&work, &env, &["commit", "--quiet", "-m", "Edit"]);
    run_git(&work, &env, &["push", "--quiet", "origin", "HEAD"]);
}

/// The passphrase the tests use for new data keys.
pub const PASSPHRASE: &str = "correct horse";

/// The fixed clock of every [`Machine`], in seconds since the Unix epoch.
pub const START: u64 = 1_700_000_000;

/// The backup folder of a sync at [`START`].
pub const FOLDER: &str = "20231114T221320Z";

/// Sets the permission bits of `path` to `mode`; the returned guard gives it 0700 back when
/// dropped, even during a panic, so that it can be deleted.
pub fn with_mode(path: &Path, mode: u32) -> RestoreMode<'_> {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    RestoreMode(path)
}

/// See [`with_mode`].
#[must_use = "dropping it gives the mode back at once"]
pub struct RestoreMode<'a>(&'a Path);

impl Drop for RestoreMode<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
    }
}

/// `~/<rel>`.
pub fn home_path(rel: &str) -> HomePath {
    format!("~/{rel}").parse().unwrap()
}

/// The first answer to the passphrase question.
pub fn pass() -> Answer {
    Answer::Passphrase {
        retry: false,
        reply: Some(PASSPHRASE),
    }
}

/// [`run_sync`] with a new session and scripted answers.
pub fn try_sync_failing(
    ctx: &Ctx,
    answers: impl IntoIterator<Item = Answer>,
) -> Result<SyncOutcome, Box<SyncFailure>> {
    run_sync(
        ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new(answers),
    )
}

/// [`try_sync_failing`] without the backups of a failed sync.
pub fn try_sync(ctx: &Ctx, answers: impl IntoIterator<Item = Answer>) -> kumo::Result<SyncOutcome> {
    try_sync_failing(ctx, answers).map_err(|failure| failure.error)
}

/// Encrypts the whole home file `path` into the data repository and commits it locally, as
/// [`apply`] does. `None` when the user cancels.
pub fn add(
    ctx: &Ctx,
    session: &mut Session,
    prompts: &mut dyn Prompts,
    path: &HomePath,
) -> kumo::Result<Option<EntryId>> {
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![NewFile {
            path: path.clone(),
            encryption: Encryption::File,
        }],
    };
    let applied = apply(ctx, session, prompts, &changes)?;
    Ok(applied.map(|applied| applied.added[0].id))
}

/// Writes each `(rel, content, encryption)` to the home directory of `m` and adds them in one
/// commit with `answer`; returns their ids in the same order.
pub fn track(
    m: &Machine,
    ctx: &Ctx,
    files: &[(&str, &[u8], Encryption)],
    answer: Answer,
) -> Vec<EntryId> {
    let mut add = Vec::new();
    for (rel, content, encryption) in files {
        m.write_home(rel, content, 0o600);
        add.push(NewFile {
            path: home_path(rel),
            encryption: encryption.clone(),
        });
    }
    let changes = Changes {
        untrack: Vec::new(),
        add,
    };
    let applied = apply(
        ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new([answer]),
        &changes,
    )
    .unwrap()
    .unwrap();
    applied.added.iter().map(|file| file.id).collect()
}

/// [`try_sync`] that must end with [`SyncOutcome::Synced`]; returns the plan.
pub fn sync_plan(ctx: &Ctx, answers: impl IntoIterator<Item = Answer>) -> SyncPlan {
    synced(ctx, answers).0
}

/// [`try_sync`] that must end with [`SyncOutcome::Synced`]; returns the plan and the backups.
pub fn synced(
    ctx: &Ctx,
    answers: impl IntoIterator<Item = Answer>,
) -> (SyncPlan, Option<BackupReport>) {
    match try_sync(ctx, answers).unwrap() {
        SyncOutcome::Synced { plan, backups } => (*plan, backups),
        other => panic!("expected a sync, got {other:?}"),
    }
}

/// Prepares to check that a sync on `m` changes nothing: sets `last_sync` to a time the fixed clock
/// never gives, then records `HEAD`, the state and the tip of `remote`. The returned check also
/// requires a clean work tree.
pub fn expect_unchanged<'a>(m: &'a Machine, remote: &'a Remote) -> impl Fn() + 'a {
    m.mark_last_sync();
    let state = m.state();
    let head = m.git().head().unwrap();
    let tip = remote.branch_tip("main");
    move || {
        assert_eq!(m.git().head().unwrap(), head);
        assert_eq!(m.state(), state);
        assert_eq!(remote.branch_tip("main"), tip);
        m.assert_clean();
        assert_no_merge(m);
    }
}

/// Runs git in the data repository of a machine as the user would in a terminal, from a closure
/// that outlives the borrow of the machine.
#[derive(Clone)]
pub struct UserGit {
    repo: PathBuf,
    env: Vec<(OsString, OsString)>,
}

/// What [`UserGit::snapshot`] records.
#[derive(PartialEq, Eq, Debug)]
pub struct RepoSnapshot {
    status: String,
    index: String,
    head: String,
    main: String,
    manifest: Option<Vec<u8>>,
    operation_files: Vec<(&'static str, Option<Vec<u8>>)>,
}

impl UserGit {
    pub fn of(m: &Machine) -> Self {
        Self {
            repo: m.repo(),
            env: m.env.git_env.clone(),
        }
    }

    /// Runs git and returns whether it succeeded.
    pub fn run(&self, args: &[&str]) -> bool {
        git_output(&self.repo, &self.env, args, None)
            .status
            .success()
    }

    fn text(&self, args: &[&str]) -> String {
        String::from_utf8(run_git(&self.repo, &self.env, args)).unwrap()
    }

    /// The status, the index with its conflict stages, `HEAD`, `main`, `kumo.toml`, and the files
    /// git keeps in `.git` while an operation is stopped halfway.
    pub fn snapshot(&self) -> RepoSnapshot {
        let git_dir = self.repo.join(".git");
        let operation_files = ["MERGE_HEAD", "CHERRY_PICK_HEAD", "rebase-merge/head-name"]
            .into_iter()
            .map(|name| (name, std::fs::read(git_dir.join(name)).ok()))
            .collect();
        RepoSnapshot {
            status: self.text(&["status", "--porcelain=v1", "--untracked-files=all"]),
            index: self.text(&["ls-files", "-s"]),
            head: self.text(&["rev-parse", "HEAD"]),
            main: self.text(&["rev-parse", "refs/heads/main"]),
            manifest: std::fs::read(self.repo.join("kumo.toml")).ok(),
            operation_files,
        }
    }
}

/// Checks that no merge is in progress on `m` and that kumo's merge marker is gone.
pub fn assert_no_merge(m: &Machine) {
    assert_eq!(m.git().merge_head().unwrap(), None);
    assert!(!m.env.paths().merge.exists(), "merge marker");
}

/// Answers the passphrase question and confirms.
pub fn pass_and_confirm() -> [Answer; 2] {
    [pass(), Answer::Confirm(true)]
}

/// Answers the passphrase question, keeps `choice` of the conflict at `~/<rel>` and confirms.
pub fn resolving(rel: &'static str, choice: Choice) -> [Answer; 3] {
    [
        pass(),
        Answer::Choose(rel, Some(choice)),
        Answer::Confirm(true),
    ]
}

/// [`sync_plan`] answering the passphrase and confirming.
pub fn sync_confirming(ctx: &Ctx) -> SyncPlan {
    sync_plan(ctx, pass_and_confirm())
}

/// [`sync_plan`] on `m` that checks the commits the plan counts against what the sync did: the
/// commits to push against the commits `main` on `remote` moved by, and the commits to pull
/// against the commits of `main` that `HEAD` lacked before the sync, all of which `HEAD` holds
/// after it. Both must be `expected`. Returns the plan.
pub fn sync_counting(
    m: &Machine,
    ctx: &Ctx,
    remote: &Remote,
    expected: Divergence,
    answers: impl IntoIterator<Item = Answer>,
) -> SyncPlan {
    let head = m.git().head().unwrap().unwrap();
    let tip = remote.branch_tip("main");
    let plan = sync_plan(ctx, answers);
    let pushed_to = remote.branch_tip("main");
    let count = |from: &CommitId, to: &CommitId| -> u32 {
        let range = format!("{}..{}", from.as_str(), to.as_str());
        m.run_git(&["rev-list", "--count", &range])
            .trim_end()
            .parse()
            .unwrap()
    };
    m.run_git(&["merge-base", "--is-ancestor", tip.as_str(), "HEAD"]);
    let done = commits(count(&tip, &pushed_to), count(&head, &tip));
    assert_eq!(plan.divergence, Some(expected), "planned commits");
    assert_eq!(done, expected, "commits done");
    plan
}

/// The commits a plan counts: `ahead` to push and `behind` to pull.
pub fn commits(ahead: u32, behind: u32) -> Divergence {
    Divergence { ahead, behind }
}

/// Answers the question for a new passphrase with [`PASSPHRASE`].
pub fn new_pass() -> Answer {
    Answer::NewPassphrase(Some(PASSPHRASE))
}

/// The names in the folder `dir`, sorted; empty when there is no such folder.
pub fn names_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// `HEAD`, the state and `kumo.toml` of `m`.
pub fn snapshot(m: &Machine, ctx: &Ctx) -> (Option<CommitId>, State, Vec<u8>) {
    (
        m.git().head().unwrap(),
        State::load(&ctx.paths().state).unwrap(),
        std::fs::read(m.repo().join("kumo.toml")).unwrap(),
    )
}

/// Values encryption of a dotenv file with `identifiers` as its secrets.
pub fn dotenv_values(identifiers: &[&str]) -> Encryption {
    let identifiers = identifiers.iter().map(|&i| i.to_owned()).collect();
    Encryption::Values(Secrets::new(Syntax::Dotenv, identifiers).unwrap())
}

/// A dotenv file that assigns `A` 600 000 times. Values encryption of `A` stores it in more than
/// 16 MiB.
pub fn many_assignments() -> Vec<u8> {
    "A=1\n".repeat(600_000).into_bytes()
}

/// A dotenv file that assigns `count` variables with long names, and the names.
pub fn many_variables(count: usize) -> (Vec<u8>, Vec<String>) {
    let names: Vec<String> = (0..count)
        .map(|n| format!("A_RATHER_LONG_VARIABLE_NAME_{n:05}"))
        .collect();
    let mut lines: Vec<String> = names.iter().map(|name| format!("{name}=v")).collect();
    lines.push(String::new());
    (lines.join("\n").into_bytes(), names)
}

/// Two machines that track `~/.zshrc`: A added it with `zsh 1\n` and mode 0640 and pushed, and B
/// received it. Bind it to a name, not `_`, so that nothing is deleted.
pub struct World {
    pub remote: Remote,
    pub a: Machine,
    pub a_ctx: Ctx,
    pub b: Machine,
    pub b_ctx: Ctx,
    pub zshrc: EntryId,
}

impl World {
    pub fn new() -> Self {
        let (remote, a, a_ctx) = started();
        let zshrc = a.add(&a_ctx, ".zshrc", b"zsh 1\n", 0o640, new_pass());
        sync_confirming(&a_ctx);
        let b = Machine::new("Test B");
        let b_ctx = b.first_run(&remote);
        sync_confirming(&b_ctx);
        Self {
            remote,
            a,
            a_ctx,
            b,
            b_ctx,
            zshrc,
        }
    }

    /// Writes `bytes` with `mode` to B's `rel` and has B commit it, with the push refused.
    pub fn commit_unpushed_on_b(&self, rel: &str, bytes: &[u8], mode: u32) {
        self.b.write_home(rel, bytes, mode);
        self.remote.reject_pushes();
        assert!(matches!(
            try_sync(&self.b_ctx, pass_and_confirm()),
            Err(kumo::Error::PushRefused { .. })
        ));
        self.remote.accept_pushes();
    }

    /// Checks that A and B have the remote's commit, and both `~/.zshrc` files have `bytes`,
    /// recorded.
    pub fn agree(&self, bytes: &[u8]) {
        for m in [&self.a, &self.b] {
            assert_eq!(m.read_home(".zshrc").unwrap(), bytes);
            assert_eq!(m.recorded_hash(self.zshrc), ContentHash::of(bytes));
            assert_no_merge(m);
            m.assert_clean();
        }
        assert_eq!(self.a.git().head().unwrap(), self.b.git().head().unwrap());
        assert_eq!(
            self.b.git().head().unwrap(),
            Some(self.remote.branch_tip("main"))
        );
    }
}

/// Machine "Test A" after its first run against a new remote. Bind the remote to a name, not `_`,
/// so that it is not deleted.
pub fn started() -> (Remote, Machine, Ctx) {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run(&remote);
    (remote, a, ctx)
}

/// Runs `take_lock` again while it fails with [`kumo::Error::Locked`], for up to two seconds. A
/// git child process of another test can hold a just-released lock briefly.
fn retry_locked<T>(mut take_lock: impl FnMut() -> kumo::Result<T>) -> kumo::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match take_lock() {
            Err(kumo::Error::Locked { .. }) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return result,
        }
    }
}

/// One machine: its own HOME, a fixed clock and an isolated git environment.
pub struct Machine {
    home: TempDir,
    name: String,
    pub env: Env,
}

impl Machine {
    /// A machine named `name` whose git identity is `name`.
    pub fn new(name: &str) -> Self {
        let email = format!("{}@example.com", name.replace(' ', ".").to_lowercase());
        Self::build(name, Some(&email))
    }

    /// A machine named `name` whose git has no identity configured. Panics when the test process
    /// sets an identity through the environment, which would override that.
    pub fn without_identity(name: &str) -> Self {
        for var in [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
        ] {
            assert!(
                std::env::var_os(var).is_none(),
                "unset {var} to run the tests that need a missing git identity"
            );
        }
        Self::build(name, None)
    }

    fn build(name: &str, email: Option<&str>) -> Self {
        let home = tempfile::tempdir().unwrap();
        let env = Env {
            home: home.path().to_path_buf(),
            clock: Clock::Fixed(SystemTime::UNIX_EPOCH + Duration::from_secs(START)),
            git_env: git_env(home.path(), email.map(|email| (name, email))),
            curl_env: Vec::new(),
            current_exe: None,
        };
        Self {
            home,
            name: name.to_owned(),
            env,
        }
    }

    /// [`first_run`] against `remote` with this machine's name, [`test_kdf`] and no theme.
    pub fn try_first_run(&self, remote: &Remote) -> kumo::Result<Ctx> {
        self.try_first_run_with_theme(remote, None)
    }

    /// [`first_run`] against `remote` with this machine's name, [`test_kdf`] and `theme`.
    pub fn try_first_run_with_theme(
        &self,
        remote: &Remote,
        theme: Option<Appearance>,
    ) -> kumo::Result<Ctx> {
        self.try_first_run_url(remote.url(), theme)
    }

    /// [`first_run`] against the remote at `url` with this machine's name, [`test_kdf`] and
    /// `theme`.
    pub fn try_first_run_url(&self, url: &str, theme: Option<Appearance>) -> kumo::Result<Ctx> {
        self.run_first(url, theme, &Running::default(), [])
            .map(|ctx| ctx.expect("nothing was asked"))
    }

    /// [`first_run`] against the remote at `url` with this machine's name, [`test_kdf`] and no
    /// theme, answered with `answers`. `running` can stop it.
    pub fn answered_first_run(
        &self,
        url: &str,
        running: &Running,
        answers: impl IntoIterator<Item = Answer>,
    ) -> kumo::Result<Option<Ctx>> {
        self.run_first(url, None, running, answers)
    }

    /// [`first_run`], waiting for the lock as [`retry_locked`] does.
    fn run_first(
        &self,
        url: &str,
        theme: Option<Appearance>,
        running: &Running,
        answers: impl IntoIterator<Item = Answer>,
    ) -> kumo::Result<Option<Ctx>> {
        let mut prompts = ScriptedPrompts::new(answers);
        retry_locked(|| {
            first_run(
                &self.env,
                test_kdf(),
                url,
                self.name.parse()?,
                theme,
                running,
                &mut prompts,
            )
        })
    }

    pub fn first_run(&self, remote: &Remote) -> Ctx {
        self.try_first_run(remote).unwrap()
    }

    pub fn first_run_with_theme(&self, remote: &Remote, theme: Appearance) -> Ctx {
        self.try_first_run_with_theme(remote, Some(theme)).unwrap()
    }

    /// The names in the folder of temporary files, sorted; empty when there is no such folder.
    pub fn tmp_names(&self) -> Vec<String> {
        names_in(&self.env.paths().tmp)
    }

    /// Checks that this machine is not set up and that a first run that ended left nothing but what
    /// the next one uses again.
    pub fn assert_not_set_up(&self) {
        let paths = self.env.paths();
        assert!(!is_set_up(&paths).unwrap());
        for name in names_in(&paths.root) {
            assert!([".gitignore", "lock", "tmp"].contains(&&*name), "{name}");
        }
        assert_eq!(self.tmp_names(), Vec::<String>::new());
        for name in names_in(self.home()) {
            assert!(!name.starts_with(".kumo-"), "{name}");
        }
    }

    /// [`Ctx::open`] on this machine, waiting for the lock as [`retry_locked`] does.
    pub fn reopen(&self) -> kumo::Result<Ctx> {
        retry_locked(|| Ctx::open(&self.env, test_kdf(), &Running::default()))
    }

    /// [`name_machine`] on this machine, waiting for the lock as [`retry_locked`] does.
    pub fn rename(&self, machine_name: &str) -> kumo::Result<()> {
        retry_locked(|| name_machine(&self.env, machine_name.parse()?))
    }

    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// The data repository, `~/.kumo/repo`.
    pub fn repo(&self) -> PathBuf {
        self.env.paths().repo
    }

    pub fn git(&self) -> Git {
        Git::new(&self.repo(), &self.env.git_env)
    }

    /// The data repository as seen by git with no identity configured.
    pub fn git_without_identity(&self) -> Git {
        Git::new(&self.repo(), &git_env(self.home(), None))
    }

    /// [`Ctx::open`] on this machine with no identity configured for git.
    pub fn open_without_identity(&self) -> kumo::Result<Ctx> {
        let env = Env {
            git_env: git_env(self.home(), None),
            ..self.env.clone()
        };
        retry_locked(|| Ctx::open(&env, test_kdf(), &Running::default()))
    }

    /// Sets `key = value` in the configuration of every git command of this machine.
    pub fn add_git_config(&mut self, key: &str, value: &str) {
        add_git_config(&mut self.env.git_env, key, value);
    }

    /// Clones `remote` into the data repository and checks out its `HEAD`, if it has one.
    pub fn clone_remote(&self, remote: &Remote) -> Git {
        std::fs::create_dir_all(self.env.paths().root).unwrap();
        let git = Git::clone_repo(
            remote.url(),
            &self.repo(),
            &self.env.git_env,
            &Running::default(),
        )
        .unwrap();
        if let Some(head) = git.head().unwrap() {
            git.check_out(&head).unwrap();
        }
        git
    }

    /// Writes a file in the home directory with mode `mode`.
    pub fn write_home(&self, rel: &str, bytes: &[u8], mode: u32) {
        let path = self.home().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Writes a file in the data repository's work tree.
    pub fn write(&self, rel: &str, bytes: &[u8]) {
        let path = self.repo().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Runs git in the data repository for setup or inspection.
    pub fn run_git(&self, args: &[&str]) -> String {
        String::from_utf8(run_git(&self.repo(), &self.env.git_env, args)).unwrap()
    }

    /// Writes `~/<rel>` and adds it with a new session that gets `answer`.
    pub fn add(&self, ctx: &Ctx, rel: &str, bytes: &[u8], mode: u32, answer: Answer) -> EntryId {
        self.write_home(rel, bytes, mode);
        add(
            ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([answer]),
            &home_path(rel),
        )
        .unwrap()
        .unwrap()
    }

    /// The contents of `~/<rel>`. `None` when it does not exist.
    pub fn read_home(&self, rel: &str) -> Option<Vec<u8>> {
        match std::fs::read(self.home().join(rel)) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => panic!("read ~/{rel}: {e}"),
        }
    }

    /// The permission bits of `~/<rel>`.
    pub fn home_mode(&self, rel: &str) -> u32 {
        std::fs::metadata(self.home().join(rel))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    /// Checks that there is no backup folder.
    pub fn assert_no_backups(&self) {
        assert_eq!(self.backup_folders(), Vec::<String>::new());
    }

    /// The names in the backups folder, sorted; empty when there is no backups folder.
    pub fn backup_folders(&self) -> Vec<String> {
        names_in(&self.env.paths().backups)
    }

    /// The copy of `~/<rel>` in the backup folder, which must be the only one.
    pub fn only_backup(&self, rel: &str) -> Vec<u8> {
        let folders = self.backup_folders();
        assert_eq!(folders.len(), 1, "backup folders: {folders:?}");
        self.read_backup(&folders[0], rel)
    }

    /// The copy of `~/<rel>` in the backup folder `folder`, which must be a private file.
    pub fn read_backup(&self, folder: &str, rel: &str) -> Vec<u8> {
        let path = self.env.paths().backups.join(folder).join(rel);
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file(), "{}", path.display());
        assert_eq!(
            meta.permissions().mode() & 0o777,
            0o600,
            "{}",
            path.display()
        );
        std::fs::read(path).unwrap()
    }

    pub fn state(&self) -> State {
        State::load(&self.env.paths().state).unwrap()
    }

    /// The hash recorded for entry `id`.
    pub fn recorded_hash(&self, id: EntryId) -> ContentHash {
        self.state().recorded[&id].hash
    }

    /// Sets `last_sync` to 1, a time the fixed clock never gives, so that a test can tell whether
    /// a sync recorded its time.
    pub fn mark_last_sync(&self) {
        let mut state = self.state();
        state.last_sync = Some(1);
        state.save(&self.env.paths()).unwrap();
    }

    /// The subject of the last commit.
    pub fn last_subject(&self) -> String {
        self.run_git(&["log", "-1", "--format=%s"])
            .trim_end()
            .to_owned()
    }

    /// `git status --porcelain` lines of the data repository, listing untracked files one by one.
    pub fn status(&self) -> Vec<String> {
        let args = ["status", "--porcelain=v1", "--untracked-files=all"];
        self.run_git(&args).lines().map(str::to_owned).collect()
    }

    /// Panics unless the data repository has nothing staged, changed or untracked.
    pub fn assert_clean(&self) {
        assert_eq!(self.status(), Vec::<String>::new(), "git status");
    }

    /// The paths that differ between two commits.
    pub fn changed_paths(&self, from: &CommitId, to: &CommitId) -> Vec<String> {
        let args = [
            "diff",
            "--name-only",
            "--no-renames",
            from.as_str(),
            to.as_str(),
        ];
        self.run_git(&args).lines().map(str::to_owned).collect()
    }

    /// Runs git in the data repository and returns whether it succeeded.
    pub fn try_git(&self, args: &[&str]) -> bool {
        git_output(&self.repo(), &self.env.git_env, args, None)
            .status
            .success()
    }
}

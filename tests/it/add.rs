use std::os::unix::fs::PermissionsExt;

use kumo::Error;
use kumo::crypto::{ContentHash, SecretString, StoreKeys};
use kumo::data::codec;
use kumo::data::entry::{Entry, EntryId};
use kumo::data::meta::Meta;
use kumo::fs::home::{HomePath, MAX_FILE_SIZE};
use kumo::git::CommitId;
use kumo::ops::add::add;
use kumo::state::State;
use kumo::sync::{Ctx, Session};

use crate::support::{Answer, Machine, ScriptedPrompts, started};

const PASSPHRASE: &str = "correct horse";

fn home_path(rel: &str) -> HomePath {
    format!("~/{rel}").parse().unwrap()
}

fn new_passphrase() -> ScriptedPrompts {
    ScriptedPrompts::new([Answer::NewPassphrase(Some(PASSPHRASE))])
}

fn passphrase() -> ScriptedPrompts {
    ScriptedPrompts::new([Answer::Passphrase {
        retry: false,
        reply: Some(PASSPHRASE),
    }])
}

/// Writes `first\n` to `~/<rel>` and adds it, creating the data key with `PASSPHRASE`.
fn add_first(m: &Machine, ctx: &Ctx, session: &mut Session, rel: &str) -> EntryId {
    m.write_home(rel, b"first\n", 0o600);
    add(ctx, session, &mut new_passphrase(), &home_path(rel))
        .unwrap()
        .unwrap()
}

/// What the store of `id` decodes to with its committed entry and `PASSPHRASE`.
fn decrypt(m: &Machine, id: EntryId) -> Vec<u8> {
    let meta = Meta::load(&m.repo()).unwrap();
    let data_key = meta
        .sealed_key
        .unwrap()
        .open(&SecretString::from(PASSPHRASE))
        .unwrap();
    let entry = std::fs::read_to_string(m.repo().join(format!("entries/{id}.toml"))).unwrap();
    let stored = std::fs::read(m.repo().join(format!("store/{id}"))).unwrap();
    codec::decode(
        id,
        &Entry::from_toml(&entry).unwrap(),
        &StoreKeys::derive(&data_key),
        &stored,
    )
    .unwrap()
}

/// `HEAD`, the state and `kumo.toml`, which a failed add must leave unchanged.
fn snapshot(m: &Machine, ctx: &Ctx) -> (Option<CommitId>, State, Vec<u8>) {
    (
        m.git().head().unwrap(),
        State::load(&ctx.paths().state).unwrap(),
        std::fs::read(m.repo().join("kumo.toml")).unwrap(),
    )
}

#[test]
fn the_first_add_creates_the_data_key_and_commits() {
    let (_remote, a, ctx) = started();
    let parent = a.git().head().unwrap().unwrap();
    let mut session = Session::default();
    a.write_home(".zshrc", b"export A=1\n", 0o640);
    let id = add(
        &ctx,
        &mut session,
        &mut new_passphrase(),
        &home_path(".zshrc"),
    )
    .unwrap()
    .unwrap();

    let head = a.git().head().unwrap().unwrap();
    assert_eq!(
        a.run_git(&["log", "-1", "--format=%B"]).trim_end(),
        "Add ~/.zshrc\n\nMachine: Test A"
    );
    assert_eq!(
        a.git().changed_paths(&parent, &head).unwrap(),
        [
            format!("entries/{id}.toml"),
            "kumo.toml".to_owned(),
            format!("store/{id}")
        ]
    );
    assert_eq!(
        std::fs::read_to_string(a.repo().join(format!("entries/{id}.toml"))).unwrap(),
        "path = \"~/.zshrc\"\npermissions = \"0640\"\nencryption = \"file\"\n"
    );
    assert_eq!(decrypt(&a, id), b"export A=1\n");
    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.recorded[&id].path, home_path(".zshrc"));
    assert_eq!(state.recorded[&id].hash, ContentHash::of(b"export A=1\n"));
    assert_eq!(state.base_commit, Some(head));
    assert_eq!(a.git().status().unwrap(), []);

    a.write_home(".bashrc", b"b\n", 0o600);
    let second = add(
        &ctx,
        &mut session,
        &mut ScriptedPrompts::new([]),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(decrypt(&a, second), b"b\n");
}

#[test]
fn a_new_session_asks_for_the_passphrase() {
    let (_remote, a, ctx) = started();
    add_first(&a, &ctx, &mut Session::default(), ".zshrc");
    a.write_home(".bashrc", b"b\n", 0o600);
    let id = add(
        &ctx,
        &mut Session::default(),
        &mut passphrase(),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(decrypt(&a, id), b"b\n");
}

#[test]
fn cancelled_or_refused_keys_change_nothing() {
    let (_remote, a, ctx) = started();
    a.write_home(".zshrc", b"z\n", 0o600);
    let path = home_path(".zshrc");
    let before = snapshot(&a, &ctx);

    let mut session = Session::default();
    let mut cancel = ScriptedPrompts::new([Answer::NewPassphrase(None)]);
    assert!(
        add(&ctx, &mut session, &mut cancel, &path)
            .unwrap()
            .is_none()
    );
    let mut empty = ScriptedPrompts::new([Answer::NewPassphrase(Some(""))]);
    assert!(matches!(
        add(&ctx, &mut session, &mut empty, &path),
        Err(Error::EmptyPassphrase)
    ));
    assert_eq!(snapshot(&a, &ctx), before);
    assert_eq!(a.git().status().unwrap(), []);

    add_first(&a, &ctx, &mut Session::default(), ".bashrc");
    let before = snapshot(&a, &ctx);
    let wrong = |retry, reply| Answer::Passphrase { retry, reply };
    let mut three_wrong = ScriptedPrompts::new([
        wrong(false, Some("x")),
        wrong(true, Some("y")),
        wrong(true, Some("z")),
    ]);
    assert!(matches!(
        add(&ctx, &mut Session::default(), &mut three_wrong, &path),
        Err(Error::WrongPassphrase)
    ));
    let mut cancel = ScriptedPrompts::new([wrong(false, None)]);
    assert!(
        add(&ctx, &mut Session::default(), &mut cancel, &path)
            .unwrap()
            .is_none()
    );
    assert_eq!(snapshot(&a, &ctx), before);
    assert_eq!(a.git().status().unwrap(), []);
}

#[test]
fn adding_on_a_cloned_data_repository_moves_its_base() {
    let (remote, _a, _ctx) = started();
    let b = Machine::new("Test B");
    let ctx = b.first_run(&remote);
    let id = add_first(&b, &ctx, &mut Session::default(), ".zshrc");
    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.base_commit, b.git().head().unwrap());
    assert_eq!(state.recorded[&id].hash, ContentHash::of(b"first\n"));
}

#[test]
fn home_files_are_checked_before_any_question() {
    let (_remote, a, ctx) = started();
    std::fs::create_dir(a.home().join("dir")).unwrap();
    let limit = usize::try_from(MAX_FILE_SIZE).unwrap();
    a.write_home("big", &vec![b'x'; limit + 1], 0o600);
    std::os::unix::fs::symlink(".kumo/kumo.toml", a.home().join("inside")).unwrap();
    let before = snapshot(&a, &ctx);
    let mut session = Session::default();
    let mut add_path = |rel: &str| {
        add(
            &ctx,
            &mut session,
            &mut ScriptedPrompts::new([]),
            &home_path(rel),
        )
    };
    assert!(matches!(
        add_path("missing"),
        Err(Error::HomeFileMissing { .. })
    ));
    assert!(matches!(add_path("dir"), Err(Error::NotAFile { .. })));
    assert!(matches!(
        add_path("big"),
        Err(Error::HomeFileTooLarge { .. })
    ));
    assert!(matches!(
        add_path("inside"),
        Err(Error::InvalidHomePath { reason, .. }) if reason == "points into the data repository"
    ));
    assert_eq!(snapshot(&a, &ctx), before);
}

#[test]
fn a_tracked_file_cannot_be_added_again() {
    let (_remote, a, ctx) = started();
    let mut session = Session::default();
    add_first(&a, &ctx, &mut session, ".zshrc");
    std::fs::hard_link(a.home().join(".zshrc"), a.home().join("hard")).unwrap();
    std::os::unix::fs::symlink(".zshrc", a.home().join("soft")).unwrap();
    for rel in [".zshrc", "hard", "soft"] {
        assert!(
            matches!(
                add(
                    &ctx,
                    &mut session,
                    &mut ScriptedPrompts::new([]),
                    &home_path(rel)
                ),
                Err(Error::AlreadyTracked { .. })
            ),
            "{rel}"
        );
    }
}

#[test]
fn leftovers_are_cleared_and_only_the_new_files_are_committed() {
    let (_remote, a, ctx) = started();
    let mut session = Session::default();
    let first = add_first(&a, &ctx, &mut session, ".zshrc");
    let parent = a.git().head().unwrap().unwrap();

    a.write("store/junk", b"x");
    a.write("entries/000000000009.toml", b"junk");
    a.write("kumo.toml", b"format = 1\n# changed\n");
    std::fs::remove_file(a.repo().join(format!("entries/{first}.toml"))).unwrap();
    a.write("README", b"mine\n");
    a.git()
        .stage(&["README", "entries/000000000009.toml"])
        .unwrap();

    a.write_home(".bashrc", b"b\n", 0o600);
    let second = add(
        &ctx,
        &mut session,
        &mut ScriptedPrompts::new([]),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();

    let head = a.git().head().unwrap().unwrap();
    assert_eq!(
        a.git().changed_paths(&parent, &head).unwrap(),
        [format!("entries/{second}.toml"), format!("store/{second}")]
    );
    assert!(a.repo().join(format!("entries/{first}.toml")).exists());
    assert!(!a.repo().join("store/junk").exists());
    assert_eq!(std::fs::read(a.repo().join("README")).unwrap(), b"mine\n");
    let status = a.git().status().unwrap();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].path, "README");
}

#[test]
fn a_merge_in_progress_is_refused() {
    let (_remote, a, ctx) = started();
    let head = a.git().head().unwrap().unwrap();
    std::fs::write(a.repo().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    a.write_home(".zshrc", b"z\n", 0o600);
    assert!(matches!(
        add(
            &ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".zshrc")
        ),
        Err(Error::OperationInProgress("merge"))
    ));
}

#[test]
fn a_missing_author_writes_nothing() {
    let (remote, _a, _ctx) = started();
    let b = Machine::without_identity("Test B");
    let ctx = b.first_run(&remote);
    b.write_home(".zshrc", b"z\n", 0o600);
    let before = snapshot(&b, &ctx);
    assert!(matches!(
        add(
            &ctx,
            &mut Session::default(),
            &mut new_passphrase(),
            &home_path(".zshrc")
        ),
        Err(Error::GitIdentityMissing)
    ));
    assert_eq!(snapshot(&b, &ctx), before);
    assert_eq!(b.git().status().unwrap(), []);
}

/// Gives a directory mode 0700 back when dropped, even during a panic, so that it can be deleted.
struct RestoreMode<'a>(&'a std::path::Path);

impl Drop for RestoreMode<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
    }
}

#[test]
fn a_failed_state_save_keeps_the_commit_but_not_the_new_key() {
    let (_remote, a, ctx) = started();
    let init = a.git().head().unwrap().unwrap();
    let state_before = std::fs::read(&ctx.paths().state).unwrap();
    a.write_home(".zshrc", b"z\n", 0o600);
    let machine_dir = &ctx.paths().machine_dir;
    std::fs::set_permissions(machine_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let restore = RestoreMode(machine_dir);
    let mut session = Session::default();
    let result = add(
        &ctx,
        &mut session,
        &mut new_passphrase(),
        &home_path(".zshrc"),
    );
    drop(restore);

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    let commit = a.git().head().unwrap().unwrap();
    assert_ne!(commit, init);
    assert_eq!(a.git().status().unwrap(), []);
    assert_eq!(std::fs::read(&ctx.paths().state).unwrap(), state_before);

    a.write_home(".bashrc", b"b\n", 0o600);
    add(&ctx, &mut session, &mut passphrase(), &home_path(".bashrc"))
        .unwrap()
        .unwrap();
    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.base_commit, Some(init));
    assert_eq!(state.recorded.len(), 1);
}

#[test]
fn an_entry_whose_home_file_is_gone_is_not_compared() {
    let (_remote, a, ctx) = started();
    let mut session = Session::default();
    add_first(&a, &ctx, &mut session, ".zshrc");
    std::fs::remove_file(a.home().join(".zshrc")).unwrap();
    a.write_home(".bashrc", b"b\n", 0o600);
    add(
        &ctx,
        &mut session,
        &mut ScriptedPrompts::new([]),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();
}

#[test]
fn a_linked_entries_directory_is_refused() {
    let (_remote, a, ctx) = started();
    let outside = a.home().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, a.repo().join("entries")).unwrap();
    a.run_git(&["add", "entries"]);
    a.run_git(&["commit", "--quiet", "-m", "Link"]);
    a.write_home(".zshrc", b"z\n", 0o600);
    assert!(matches!(
        add(
            &ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".zshrc")
        ),
        Err(Error::Io { action: "list", .. })
    ));
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
}

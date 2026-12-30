use kumo::Error;
use kumo::crypto::{ContentHash, SecretString, StoreKeys};
use kumo::data::codec;
use kumo::data::entry::{Entry, EntryId};
use kumo::data::manifest::Manifest;
use kumo::fs::home::MAX_FILE_BYTES;
use kumo::state::State;
use kumo::sync::{Ctx, Session, SyncOutcome};

use crate::support::{
    Answer, Machine, PASSPHRASE, ScriptedPrompts, add, home_path, new_pass, pass, snapshot,
    started, sync_confirming, try_sync, with_mode,
};

/// Prompts that answer only the question for a new passphrase.
fn scripted_new_pass() -> ScriptedPrompts {
    ScriptedPrompts::new([new_pass()])
}

/// Prompts that answer only the passphrase question.
fn scripted_pass() -> ScriptedPrompts {
    ScriptedPrompts::new([pass()])
}

/// Writes `first\n` to `~/<rel>` and adds it, creating the data key with `PASSPHRASE`.
fn add_first(m: &Machine, ctx: &Ctx, session: &mut Session, rel: &str) -> EntryId {
    m.write_home(rel, b"first\n", 0o600);
    add(ctx, session, &mut scripted_new_pass(), &home_path(rel))
        .unwrap()
        .unwrap()
}

/// What the store of `id` in the work tree decodes to with its entry and `PASSPHRASE`.
fn decode_store(m: &Machine, id: EntryId) -> Vec<u8> {
    let manifest = Manifest::load(&m.repo().join("kumo.toml")).unwrap();
    let data_key = manifest
        .sealed_key
        .unwrap()
        .open(&SecretString::from(PASSPHRASE))
        .unwrap();
    let entry = std::fs::read(m.repo().join(format!("entries/{id}.toml"))).unwrap();
    let stored = std::fs::read(m.repo().join(format!("store/{id}"))).unwrap();
    codec::decode(
        id,
        &Entry::from_toml(id, &entry).unwrap(),
        &StoreKeys::derive(&data_key),
        &stored,
    )
    .unwrap()
}

#[test]
fn the_first_add_refuses_a_remote_that_has_a_data_key() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    add_first(&a, &a_ctx, &mut Session::default(), ".zshrc");
    sync_confirming(&a_ctx);

    b.write_home(".bashrc", b"b\n", 0o600);
    let before = snapshot(&b, &b_ctx);
    assert!(matches!(
        add(
            &b_ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".bashrc")
        ),
        Err(Error::RemoteHasDataKey)
    ));
    assert_eq!(snapshot(&b, &b_ctx), before);
    b.assert_clean();
}

#[test]
fn the_first_add_refuses_a_remote_whose_branch_was_renamed() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    add_first(&a, &a_ctx, &mut Session::default(), ".zshrc");
    sync_confirming(&a_ctx);
    remote.run_git(&["branch", "-m", "main", "trunk"]);

    b.write_home(".bashrc", b"b\n", 0o600);
    let before = snapshot(&b, &b_ctx);
    let refused = add(
        &b_ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new([]),
        &home_path(".bashrc"),
    );
    assert!(
        matches!(refused, Err(Error::RemoteBranchMissing { .. })),
        "{refused:?}"
    );
    assert_eq!(snapshot(&b, &b_ctx), before);
}

#[test]
fn the_first_add_refuses_a_data_key_fetched_before_the_remote_was_emptied() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    add_first(&a, &a_ctx, &mut Session::default(), ".zshrc");
    sync_confirming(&a_ctx);
    let cancelled = try_sync(&b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(cancelled, SyncOutcome::Cancelled);
    remote.run_git(&["update-ref", "-d", "refs/heads/main"]);

    b.write_home(".bashrc", b"b\n", 0o600);
    assert!(matches!(
        add(
            &b_ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".bashrc")
        ),
        Err(Error::RemoteHasDataKey)
    ));
}

#[test]
fn a_failed_fetch_still_refuses_a_data_key_fetched_before() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    add_first(&a, &a_ctx, &mut Session::default(), ".zshrc");
    sync_confirming(&a_ctx);
    let cancelled = try_sync(&b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(cancelled, SyncOutcome::Cancelled);

    b.run_git(&["remote", "set-url", "origin", "/nonexistent/remote.git"]);
    b.write_home(".bashrc", b"b\n", 0o600);
    assert!(matches!(
        add(
            &b_ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".bashrc")
        ),
        Err(Error::RemoteHasDataKey)
    ));
}

#[test]
fn the_first_add_creates_the_data_key_when_the_fetch_fails() {
    let (_remote, a, ctx) = started();
    a.run_git(&["remote", "set-url", "origin", "/nonexistent/remote.git"]);
    let id = add_first(&a, &ctx, &mut Session::default(), ".zshrc");
    assert_eq!(decode_store(&a, id), b"first\n");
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
        &mut scripted_new_pass(),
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
        a.changed_paths(&parent, &head),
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
    assert_eq!(decode_store(&a, id), b"export A=1\n");
    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.recorded[&id].path, home_path(".zshrc"));
    assert_eq!(state.recorded[&id].hash, ContentHash::of(b"export A=1\n"));
    assert_eq!(state.base_commit, Some(head));
    a.assert_clean();

    a.write_home(".bashrc", b"b\n", 0o600);
    let second = add(
        &ctx,
        &mut session,
        &mut ScriptedPrompts::new([]),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(decode_store(&a, second), b"b\n");
}

#[test]
fn a_new_session_asks_for_the_passphrase() {
    let (_remote, a, ctx) = started();
    add_first(&a, &ctx, &mut Session::default(), ".zshrc");
    a.write_home(".bashrc", b"b\n", 0o600);
    let id = add(
        &ctx,
        &mut Session::default(),
        &mut scripted_pass(),
        &home_path(".bashrc"),
    )
    .unwrap()
    .unwrap();
    assert_eq!(decode_store(&a, id), b"b\n");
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
    for short in ["", "abcdefghijk"] {
        let mut prompts = ScriptedPrompts::new([Answer::NewPassphrase(Some(short))]);
        assert!(matches!(
            add(&ctx, &mut session, &mut prompts, &path),
            Err(Error::PassphraseTooShort { min: 12 })
        ));
    }
    assert_eq!(snapshot(&a, &ctx), before);
    a.assert_clean();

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
    a.assert_clean();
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
    let limit = usize::try_from(MAX_FILE_BYTES).unwrap();
    a.write_home("big", &vec![b'x'; limit + 1], 0o600);
    std::os::unix::fs::symlink(".kumo/repo/kumo.toml", a.home().join("inside")).unwrap();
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
        Err(Error::InvalidHomePath { reason, .. }) if reason == "points into ~/.kumo"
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
        a.changed_paths(&parent, &head),
        [format!("entries/{second}.toml"), format!("store/{second}")]
    );
    assert!(a.repo().join(format!("entries/{first}.toml")).exists());
    assert!(!a.repo().join("store/junk").exists());
    assert_eq!(std::fs::read(a.repo().join("README")).unwrap(), b"mine\n");
    assert_eq!(a.status(), ["?? README"]);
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
fn a_missing_identity_writes_nothing() {
    let (remote, _a, _ctx) = started();
    let b = Machine::without_identity("Test B");
    let ctx = b.first_run(&remote);
    b.write_home(".zshrc", b"z\n", 0o600);
    let before = snapshot(&b, &ctx);
    assert!(matches!(
        add(
            &ctx,
            &mut Session::default(),
            &mut scripted_new_pass(),
            &home_path(".zshrc")
        ),
        Err(Error::GitIdentityMissing)
    ));
    assert_eq!(snapshot(&b, &ctx), before);
    b.assert_clean();
}

#[test]
fn a_failed_state_save_keeps_the_commit_but_not_the_new_key() {
    let (_remote, a, ctx) = started();
    let init = a.git().head().unwrap().unwrap();
    let state_before = std::fs::read(&ctx.paths().state).unwrap();
    a.write_home(".zshrc", b"z\n", 0o600);
    let restore = with_mode(ctx.paths().state.parent().unwrap(), 0o500);
    let mut session = Session::default();
    let result = add(
        &ctx,
        &mut session,
        &mut scripted_new_pass(),
        &home_path(".zshrc"),
    );
    drop(restore);

    assert!(matches!(result, Err(Error::Io { .. })), "{result:?}");
    let commit = a.git().head().unwrap().unwrap();
    assert_ne!(commit, init);
    a.assert_clean();
    assert_eq!(std::fs::read(&ctx.paths().state).unwrap(), state_before);

    a.write_home(".bashrc", b"b\n", 0o600);
    add(
        &ctx,
        &mut session,
        &mut scripted_pass(),
        &home_path(".bashrc"),
    )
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
fn a_linked_entries_or_store_directory_is_refused() {
    for dir in ["entries", "store"] {
        let (_remote, a, ctx) = started();
        let outside = a.home().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, a.repo().join(dir)).unwrap();
        a.run_git(&["add", dir]);
        a.run_git(&["commit", "--quiet", "-m", "Link"]);
        a.write_home(".zshrc", b"z\n", 0o600);
        let result = add(
            &ctx,
            &mut Session::default(),
            &mut ScriptedPrompts::new([]),
            &home_path(".zshrc"),
        );
        assert!(
            matches!(result, Err(Error::InvalidRepoLayout { .. })),
            "{dir}: {result:?}"
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "{dir}");
    }
}

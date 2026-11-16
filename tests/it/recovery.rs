use std::os::unix::fs::{PermissionsExt, symlink};

use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::state::Recorded;
use kumo::sync::SyncOutcome;

use crate::support::{
    Answer, World, expect_unchanged, home_path, pass, pass_and_confirm, push_change,
    sync_confirming, try_sync,
};

#[test]
fn a_force_pushed_remote_loses_nothing() {
    let w = World::new();
    let old = w.remote.branch_tip("main");
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.remote.reset_branch(&old);

    let plan = sync_confirming(&w.b_ctx);
    assert!(plan.receive.is_empty() && plan.send.is_empty());
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
}

#[test]
fn a_push_that_loses_the_race_is_finished_by_the_next_sync() {
    let w = World::new();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    let url = w.remote.url().to_owned();
    let race = Answer::ConfirmAfter(
        Box::new(move || {
            push_change(&url, |work| {
                std::fs::write(work.join("README"), "other\n").unwrap();
            });
        }),
        true,
    );
    w.b.mark_last_sync();
    assert!(matches!(
        try_sync(&w.b_ctx, [pass(), race]),
        Err(Error::PushRejected)
    ));
    let state = w.b.state();
    assert_eq!(state.recorded[&w.zshrc].hash, ContentHash::of(b"zsh 2\n"));
    assert_eq!(state.base_commit, w.b.git().head().unwrap());
    assert_eq!(state.last_sync, Some(1));

    sync_confirming(&w.b_ctx);
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert!(w.a.repo().join("README").exists());
}

#[test]
fn a_change_made_after_a_failed_push_is_sent_next_time() {
    let w = World::new();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.remote.reject_pushes();
    assert!(matches!(
        try_sync(&w.b_ctx, pass_and_confirm()),
        Err(Error::Git {
            command: "push",
            ..
        })
    ));
    w.remote.accept_pushes();
    w.b.write_home(".zshrc", b"zsh 3\n", 0o600);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send.len(), 1);
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 3\n");
}

#[test]
fn a_file_added_on_a_cloned_machine_then_changed_is_sent() {
    let w = World::new();
    w.b.add(&w.b_ctx, ".b", b"b 1\n", 0o600, pass());
    w.b.write_home(".b", b"b 2\n", 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send.len(), 1);
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.read_home(".b").unwrap(), b"b 2\n");
}

#[test]
fn a_write_that_fails_halfway_is_finished_by_the_next_sync() {
    let w = World::new();
    let a = w.a.add(&w.a_ctx, ".a", b"a\n", 0o600, pass());
    let f = w.a.add(&w.a_ctx, "locked/f", b"f\n", 0o600, pass());
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let locked = w.b.home().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    let before = w.b.state();

    assert!(matches!(
        try_sync(&w.b_ctx, pass_and_confirm()),
        Err(Error::Io {
            action: "create",
            ..
        })
    ));
    // Home files are written in entry id order, so those before `locked/f` are done.
    let mut expected = before.recorded.clone();
    for (id, rel, bytes) in [(a, ".a", &b"a\n"[..]), (w.zshrc, ".zshrc", b"zsh 2\n")] {
        if id < f {
            let recorded = Recorded {
                path: home_path(rel),
                hash: ContentHash::of(bytes),
            };
            expected.insert(id, recorded);
        }
    }
    let state = w.b.state();
    assert_eq!(state.base_commit, before.base_commit);
    assert_eq!(state.recorded, expected);

    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
    sync_confirming(&w.b_ctx);
    assert_eq!(w.b.read_home(".a").unwrap(), b"a\n");
    assert_eq!(w.b.read_home("locked/f").unwrap(), b"f\n");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert_eq!(w.b.state().recorded.len(), 3);
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn a_file_written_before_a_failed_write_can_be_sent_after_editing() {
    let w = World::new();
    let first = w.a.add(&w.a_ctx, "x/f", b"x\n", 0o600, pass());
    let second = w.a.add(&w.a_ctx, "y/f", b"y\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    // Home files are written in entry id order: the first one is written, the second one fails.
    let (written, blocked) = if first < second {
        ("x", "y")
    } else {
        ("y", "x")
    };
    let blocked_dir = w.b.home().join(blocked);
    std::fs::create_dir(&blocked_dir).unwrap();
    std::fs::set_permissions(&blocked_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(matches!(
        try_sync(&w.b_ctx, pass_and_confirm()),
        Err(Error::Io { .. })
    ));

    std::fs::set_permissions(&blocked_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    w.b.write_home(&format!("{written}/f"), b"edited\n", 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(&format!("{written}/f"))]);
    assert_eq!(plan.receive, [home_path(&format!("{blocked}/f"))]);
}

#[test]
fn an_unreadable_home_file_stops_the_sync() {
    let w = World::new();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let file = w.b.home().join(".zshrc");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::Io { action: "open", .. })
    ));
    check();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

#[test]
fn a_home_file_changed_while_confirming_is_not_overwritten() {
    let w = World::new();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let file = w.b.home().join(".zshrc");
    let edit = Answer::ConfirmAfter(
        Box::new(move || std::fs::write(file, b"edited\n").unwrap()),
        true,
    );
    let before = w.b.state();
    assert!(matches!(
        try_sync(&w.b_ctx, [pass(), edit]),
        Err(Error::HomeFileChanged { path }) if path == "~/.zshrc"
    ));
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"edited\n");
    let state = w.b.state();
    assert_eq!(state.base_commit, before.base_commit);
    assert_eq!(state.recorded, before.recorded);
    assert_eq!(
        try_sync(&w.b_ctx, [pass()]).unwrap(),
        SyncOutcome::LocalConflicts(vec![home_path(".zshrc")])
    );
}

#[test]
fn a_link_into_the_data_repository_is_not_written_through() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".new", b"new\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    symlink(".kumo/planted", w.b.home().join(".new")).unwrap();
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, [pass()]),
        Err(Error::InvalidHomePath { .. })
    ));
    assert!(!w.b.repo().join("planted").exists());
    check();
}

#[test]
fn a_failed_fetch_changes_nothing() {
    let w = World::new();
    w.b.run_git(&["remote", "set-url", "origin", "/nonexistent/remote.git"]);
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::Git {
            command: "fetch",
            ..
        })
    ));
    check();
}

#[test]
fn an_operation_in_progress_or_a_detached_head_is_refused() {
    let w = World::new();
    let head = w.b.git().head().unwrap().unwrap();
    std::fs::write(
        w.b.repo().join(".git/CHERRY_PICK_HEAD"),
        format!("{head}\n"),
    )
    .unwrap();
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::OperationInProgress("cherry-pick"))
    ));
    std::fs::remove_file(w.b.repo().join(".git/CHERRY_PICK_HEAD")).unwrap();
    w.b.run_git(&["checkout", "--quiet", "--detach"]);
    assert!(matches!(try_sync(&w.b_ctx, []), Err(Error::DetachedHead)));
}

use std::cell::RefCell;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::rc::Rc;

use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::data::entry::Encryption;
use kumo::ops::convert::convert;
use kumo::state::Recorded;
use kumo::sync::{Session, SyncOutcome};

use crate::support::{
    Answer, Machine, RepoSnapshot, ScriptedPrompts, UserGit, World, add, assert_no_merge,
    comment_manifest, commits, expect_unchanged, home_path, pass, pass_and_confirm, push_change,
    sync_confirming, sync_counting, try_sync,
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
            push_change(&url, |work| comment_manifest(work, "other"));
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
    let manifest = std::fs::read_to_string(w.a.repo().join("kumo.toml")).unwrap();
    assert!(manifest.starts_with("# other\n"), "{manifest}");
}

#[test]
fn a_push_a_hook_refuses_keeps_the_commit_until_the_remote_accepts_it() {
    let w = World::new();
    let tip = w.remote.branch_tip("main");
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.remote.reject_pushes();
    let error = try_sync(&w.b_ctx, pass_and_confirm()).unwrap_err();
    assert!(matches!(error, Error::PushRefused { .. }), "{error}");
    assert!(
        error.to_string().contains("pre-receive hook declined"),
        "{error}"
    );
    assert_eq!(w.remote.branch_tip("main"), tip);
    let head = w.b.git().head().unwrap().unwrap();
    assert_ne!(head, tip);
    assert!(w.b.git().is_ancestor(&tip, &head).unwrap());
    assert_eq!(w.b.state().base_commit, Some(head.clone()));

    w.remote.accept_pushes();
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(1, 0), pass_and_confirm());
    assert_eq!(plan.send.len(), 0);
    assert_eq!(w.b.git().head().unwrap(), Some(head.clone()));
    assert_eq!(w.remote.branch_tip("main"), head);
}

#[test]
fn a_change_made_after_a_failed_push_is_sent_next_time() {
    let w = World::new();
    w.commit_unpushed_on_b(".zshrc", b"zsh 2\n", 0o600);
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
            action: "replace",
            ..
        })
    ));
    assert_eq!(w.b.tmp_names(), Vec::<String>::new());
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
    let error = try_sync(&w.b_ctx, []).unwrap_err();
    assert_eq!(
        error.to_string(),
        "~/.zshrc cannot be read: permission denied"
    );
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
    let cancel = Answer::Choose(".zshrc", None);
    assert_eq!(
        try_sync(&w.b_ctx, [pass(), cancel]).unwrap(),
        SyncOutcome::Cancelled
    );
}

#[test]
fn a_link_into_the_data_repository_is_not_written_through() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".new", b"new\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    symlink(".kumo/repo/planted", w.b.home().join(".new")).unwrap();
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

/// A sent `from a`, and B started merging it over a commit of its own without finishing. The
/// marker holds the commit being merged when `marked` is `MERGE_HEAD`, else the text `marked`;
/// without `marked` there is no marker.
fn unfinished_merge(w: &World, marked: Option<&str>) -> String {
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    comment_manifest(&w.b.repo(), "b");
    w.b.run_git(&["commit", "--quiet", "-am", "Comment"]);
    w.b.run_git(&["fetch", "--quiet", "origin"]);
    w.b.run_git(&["merge", "--quiet", "--no-commit", "--no-ff", "origin/main"]);
    let merge_head = w.b.run_git(&["rev-parse", "MERGE_HEAD"]);
    let path = &w.b_ctx.paths().merge;
    match marked {
        Some("MERGE_HEAD") => std::fs::write(path, &merge_head).unwrap(),
        Some(other) => std::fs::write(path, format!("{other}\n")).unwrap(),
        None => {}
    }
    merge_head
}

#[test]
fn a_merge_kumo_left_unfinished_is_undone_before_syncing() {
    let w = World::new();
    unfinished_merge(&w, Some("MERGE_HEAD"));
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from a\n");
    assert_no_merge(&w.b);
}

#[test]
fn a_merge_kumo_left_unfinished_is_undone_when_opening() {
    let w = World::new();
    unfinished_merge(&w, Some("MERGE_HEAD"));
    let World { b, b_ctx, .. } = w;
    let head = b.git().head().unwrap();
    drop(b_ctx);
    let ctx = b.reopen().unwrap();
    assert!(ctx.merge_undone());
    assert_eq!(b.git().head().unwrap(), head);
    assert_no_merge(&b);
    b.assert_clean();
}

/// Whether `error` is git's own `command` failing because the lock file at `lock` exists.
fn names_the_lock(error: &Error, command: &str, lock: &Path) -> bool {
    let named = format!("Unable to create '{}': File exists", lock.display());
    matches!(error, Error::Git { command: failed, stderr, .. }
        if *failed == command && stderr.contains(&named))
}

#[test]
fn an_unfinished_merge_is_undone_once_the_lock_file_git_left_is_deleted() {
    // git undoes the merge before it fails on `HEAD.lock`.
    for (lock, merge_stays) in [("index.lock", true), ("HEAD.lock", false)] {
        let w = World::new();
        unfinished_merge(&w, Some("MERGE_HEAD"));
        let World { b, b_ctx, .. } = w;
        let head = b.git().head().unwrap();
        let marker = b_ctx.paths().merge.clone();
        drop(b_ctx);
        let lock = b.repo().join(".git").join(lock);
        std::fs::write(&lock, "").unwrap();

        let error = b.reopen().unwrap_err();
        assert!(names_the_lock(&error, "merge --abort", &lock), "{error}");
        assert!(lock.exists() && marker.exists());
        assert_eq!(b.repo().join(".git/MERGE_HEAD").exists(), merge_stays);

        std::fs::remove_file(&lock).unwrap();
        assert_eq!(b.reopen().unwrap().merge_undone(), merge_stays);
        assert_eq!(b.git().head().unwrap(), head);
        assert_no_merge(&b);
        b.assert_clean();
    }
}

#[test]
fn a_sync_goes_ahead_once_the_lock_file_git_left_is_deleted() {
    for (lock, command) in [
        ("index.lock", "reset"),
        ("HEAD.lock", "reset"),
        ("refs/remotes/origin/main.lock", "fetch"),
    ] {
        let w = World::new();
        if command == "fetch" {
            w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
            sync_confirming(&w.a_ctx);
        }
        let lock = w.b.repo().join(".git").join(lock);
        std::fs::write(&lock, "").unwrap();
        let check = expect_unchanged(&w.b, &w.remote);

        let error = try_sync(&w.b_ctx, []).unwrap_err();
        if command == "fetch" {
            // git 2.52 and 2.53 do not name the lock file of a fetch.
            assert!(error.to_string().starts_with("git fetch failed"), "{error}");
        } else {
            assert!(names_the_lock(&error, command, &lock), "{error}");
        }
        assert!(lock.exists());
        check();

        std::fs::remove_file(&lock).unwrap();
        if command == "fetch" {
            assert_eq!(sync_confirming(&w.b_ctx).receive, [home_path(".zshrc")]);
        } else {
            assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
        }
    }
}

#[test]
fn a_merge_without_kumos_marker_is_left_to_the_user() {
    for marked in [None, Some("0".repeat(40))] {
        let w = World::new();
        let merge_head = unfinished_merge(&w, marked.as_deref());
        assert!(matches!(
            try_sync(&w.b_ctx, []),
            Err(Error::OperationInProgress("merge"))
        ));
        assert_eq!(w.b.run_git(&["rev-parse", "MERGE_HEAD"]), merge_head);
        assert!(!w.b_ctx.paths().merge.exists());
    }
}

/// Commits a comment in `kumo.toml` on `main` of `m`, then branch `side` that changes it; with
/// `conflict`, `main` changes it too after `side` branches off. `main` stays checked out.
fn user_branch(m: &Machine, conflict: bool) {
    comment_manifest(&m.repo(), "base");
    m.run_git(&["commit", "--quiet", "-am", "Comment"]);
    m.run_git(&["checkout", "--quiet", "-b", "side"]);
    comment_manifest(&m.repo(), "side");
    m.run_git(&["commit", "--quiet", "-am", "Side"]);
    m.run_git(&["checkout", "--quiet", "main"]);
    if conflict {
        comment_manifest(&m.repo(), "main");
        m.run_git(&["commit", "--quiet", "-am", "Main"]);
    }
}

/// A closure that runs `args` with `user`, which must succeed exactly when `succeeds`, and records
/// in `left` what git left.
fn user_runs(
    user: &UserGit,
    args: &'static [&'static str],
    succeeds: bool,
    left: &Rc<RefCell<Option<RepoSnapshot>>>,
) -> Box<dyn FnOnce()> {
    let (user, left) = (user.clone(), Rc::clone(left));
    Box::new(move || {
        assert_eq!(user.run(args), succeeds, "git {args:?}");
        *left.borrow_mut() = Some(user.snapshot());
    })
}

/// While B confirms a sync that sends `~/.zshrc` (`sends`) or only receives it, B's user runs
/// `args` on the branches [`user_branch`] makes. The sync fails with
/// [`Error::OperationInProgress`] of `operation` and leaves the data repository as the user left
/// it, and the home file, the state and the remote as they were. After the user runs `abort`, the
/// sync goes ahead.
fn operation_started_while_confirming(
    sends: bool,
    conflict: bool,
    args: &'static [&'static str],
    succeeds: bool,
    operation: &'static str,
    abort: &[&str],
) {
    let w = World::new();
    if sends {
        w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    } else {
        w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
        sync_confirming(&w.a_ctx);
    }
    user_branch(&w.b, conflict);
    w.b.mark_last_sync();
    let state = w.b.state();
    let tip = w.remote.branch_tip("main");
    let home = w.b.read_home(".zshrc");
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::ConfirmAfter(user_runs(&user, args, succeeds, &left), true);

    let result = try_sync(&w.b_ctx, [pass(), during]);
    assert!(
        matches!(result, Err(Error::OperationInProgress(op)) if op == operation),
        "{result:?}"
    );
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.read_home(".zshrc"), home);
    assert_eq!(w.b.state(), state);
    assert_eq!(w.remote.branch_tip("main"), tip);
    assert!(!w.b_ctx.paths().merge.exists());

    assert!(user.run(abort));
    let plan = sync_confirming(&w.b_ctx);
    let expected = home_path(".zshrc");
    assert_eq!(if sends { plan.send } else { plan.receive }, [expected]);
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
}

const MERGE_SIDE: &[&str] = &["merge", "--quiet", "--no-commit", "--no-ff", "side"];
const MERGE_ABORT: &[&str] = &["merge", "--abort"];

#[test]
fn a_merge_started_while_confirming_a_send_is_left_to_the_user() {
    operation_started_while_confirming(true, false, MERGE_SIDE, true, "merge", MERGE_ABORT);
}

#[test]
fn a_conflicted_merge_started_while_confirming_a_send_is_left_to_the_user() {
    operation_started_while_confirming(true, true, MERGE_SIDE, false, "merge", MERGE_ABORT);
}

#[test]
fn a_merge_started_while_confirming_a_receive_is_left_to_the_user() {
    operation_started_while_confirming(false, false, MERGE_SIDE, true, "merge", MERGE_ABORT);
}

#[test]
fn a_conflicted_merge_started_while_confirming_a_receive_is_left_to_the_user() {
    operation_started_while_confirming(false, true, MERGE_SIDE, false, "merge", MERGE_ABORT);
}

#[test]
fn a_cherry_pick_started_while_confirming_is_left_to_the_user() {
    operation_started_while_confirming(
        true,
        true,
        &["cherry-pick", "side"],
        false,
        "cherry-pick",
        &["cherry-pick", "--abort"],
    );
}

#[test]
fn a_rebase_started_while_confirming_is_left_to_the_user() {
    operation_started_while_confirming(
        false,
        true,
        &["rebase", "--quiet", "side"],
        false,
        "rebase",
        &["rebase", "--abort"],
    );
}

#[test]
fn a_commit_made_while_confirming_stops_the_sync() {
    let w = World::new();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.b.mark_last_sync();
    let state = w.b.state();
    let tip = w.remote.branch_tip("main");
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::ConfirmAfter(user_runs(&user, USER_COMMIT, true, &left), true);

    assert!(matches!(
        try_sync(&w.b_ctx, [pass(), during]),
        Err(Error::HeadMoved)
    ));
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.last_subject(), "User");
    assert_eq!(w.b.state(), state);
    assert_eq!(w.remote.branch_tip("main"), tip);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".zshrc")]);
}

#[test]
fn a_sync_cancelled_after_the_user_started_a_merge_leaves_it_alone() {
    let w = World::new();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    user_branch(&w.b, true);
    w.b.write("store/junk", b"x");
    let state = w.b.state();
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::ConfirmAfter(user_runs(&user, MERGE_SIDE, false, &left), false);

    assert_eq!(
        try_sync(&w.b_ctx, [pass(), during]).unwrap(),
        SyncOutcome::Cancelled
    );
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.state(), state);
    assert!(w.b.repo().join("store/junk").exists());
}

const USER_COMMIT: &[&str] = &["commit", "--quiet", "--allow-empty", "-m", "User"];

/// [`add`] of `~/<rel>` with a new session and `answers`.
fn add_with(w: &World, rel: &str, answers: impl IntoIterator<Item = Answer>) -> kumo::Result<()> {
    add(
        &w.b_ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new(answers),
        &home_path(rel),
    )
    .map(drop)
}

/// [`convert`] of B's `~/.zshrc` to no encryption with a new session and `answers`.
fn convert_zshrc(w: &World, answers: impl IntoIterator<Item = Answer>) -> kumo::Result<()> {
    convert(
        &w.b_ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new(answers),
        w.zshrc,
        &Encryption::None,
    )
    .map(drop)
}

#[test]
fn a_commit_made_while_adding_a_file_stops_it() {
    let w = World::new();
    w.b.write_home(".b", b"b\n", 0o600);
    let state = w.b.state();
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::PassAfter(user_runs(&user, USER_COMMIT, true, &left));

    let result = add_with(&w, ".b", [during]);
    assert!(matches!(result, Err(Error::HeadMoved)), "{result:?}");
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.state(), state);
    assert_eq!(w.b.last_subject(), "User");
}

#[test]
fn a_commit_made_while_converting_stops_it() {
    let w = World::new();
    let state = w.b.state();
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::PassAfter(user_runs(&user, USER_COMMIT, true, &left));

    let result = convert_zshrc(&w, [during]);
    assert!(matches!(result, Err(Error::HeadMoved)), "{result:?}");
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.state(), state);
    assert_eq!(w.b.last_subject(), "User");
}

#[test]
fn cancelling_the_passphrase_of_an_add_or_a_conversion_cleans_nothing() {
    let w = World::new();
    w.b.write_home(".b", b"b\n", 0o600);
    w.b.write("store/junk", b"x");
    let cancel = || Answer::Passphrase {
        retry: false,
        reply: None,
    };
    let status = w.b.status();
    assert!(add_with(&w, ".b", [cancel()]).is_ok());
    assert_eq!(w.b.status(), status);
    assert!(convert_zshrc(&w, [cancel()]).is_ok());
    assert_eq!(w.b.status(), status);
}

#[test]
fn a_merge_started_while_adding_a_file_is_left_to_the_user() {
    let w = World::new();
    user_branch(&w.b, true);
    w.b.write_home(".b", b"b\n", 0o600);
    let state = w.b.state();
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::PassAfter(user_runs(&user, MERGE_SIDE, false, &left));

    let result = add_with(&w, ".b", [during]);
    assert!(
        matches!(result, Err(Error::OperationInProgress("merge"))),
        "{result:?}"
    );
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.state(), state);
    assert!(!w.b_ctx.paths().merge.exists());
}

#[test]
fn a_merge_started_while_converting_is_left_to_the_user() {
    let w = World::new();
    user_branch(&w.b, false);
    let state = w.b.state();
    let user = UserGit::of(&w.b);
    let left = Rc::new(RefCell::new(None));
    let during = Answer::PassAfter(user_runs(&user, MERGE_SIDE, true, &left));

    let result = convert_zshrc(&w, [during]);
    assert!(
        matches!(result, Err(Error::OperationInProgress("merge"))),
        "{result:?}"
    );
    assert_eq!(Some(user.snapshot()), left.take());
    assert_eq!(w.b.state(), state);
    assert!(!w.b_ctx.paths().merge.exists());
}

#[test]
fn a_conflict_outside_the_entries_merged_by_hand_is_pushed_by_the_next_sync() {
    let w = World::new();
    w.remote.edit(|work| comment_manifest(work, "theirs"));
    comment_manifest(&w.b.repo(), "mine");
    w.b.run_git(&["commit", "--quiet", "-am", "Comment"]);
    assert_eq!(
        try_sync(&w.b_ctx, pass_and_confirm()).unwrap(),
        SyncOutcome::NonEntryConflict
    );

    w.b.run_git(&["fetch", "--quiet", "origin"]);
    assert!(!w.b.try_git(&["merge", "--quiet", "origin/main"]));
    w.b.run_git(&["checkout", "--theirs", "kumo.toml"]);
    comment_manifest(&w.b.repo(), "both");
    w.b.run_git(&["add", "kumo.toml"]);
    w.b.run_git(&["commit", "--quiet", "--no-edit"]);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 0), pass_and_confirm());
    assert!(plan.send.is_empty() && plan.receive.is_empty());
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
    let manifest = std::fs::read_to_string(w.b.repo().join("kumo.toml")).unwrap();
    assert!(manifest.starts_with("# both\nformat = 1\n"), "{manifest}");
    assert_no_merge(&w.b);
    w.b.assert_clean();
    assert_eq!(w.b.state().base_commit, w.b.git().head().unwrap());
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn a_marker_without_a_merge_is_removed() {
    let w = World::new();
    let marker = &w.b_ctx.paths().merge;
    std::fs::write(marker, "x\n").unwrap();
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
    assert!(!marker.exists());
}

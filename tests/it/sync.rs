use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::fs::Permissions;
use kumo::sync::{Incoming, SyncOutcome, SyncPlan, status};

use crate::support::{
    Answer, Machine, Remote, World, commits, expect_unchanged, home_path, new_pass, pass,
    pass_and_confirm, started, sync_confirming, sync_counting, sync_plan, try_sync,
};

#[test]
fn a_file_added_on_one_machine_reaches_another() {
    let w = World::new();
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    assert_eq!(w.b.home_mode(".zshrc"), 0o640);
    let state = w.b.state();
    assert_eq!(state.recorded[&w.zshrc].path, home_path(".zshrc"));
    assert_eq!(state.recorded[&w.zshrc].hash, ContentHash::of(b"zsh 1\n"));
    assert_eq!(state.base_commit, w.b.git().head().unwrap());
    assert_eq!(state.last_sync, Some(1_700_000_000));
    assert_eq!(w.b.git().head().unwrap(), w.a.git().head().unwrap());
    assert_eq!(w.a.state().last_sync, Some(1_700_000_000));
}

#[test]
fn the_first_sync_after_adding_asks_to_push() {
    let (remote, a, ctx) = started();
    let before = remote.branch_tip("main");
    a.add(&ctx, ".zshrc", b"z\n", 0o600, new_pass());
    let plan = sync_counting(&a, &ctx, &remote, commits(1, 0), pass_and_confirm());
    assert!(plan.send.is_empty() && plan.receive.is_empty() && plan.forget.is_empty());
    let head = a.git().head().unwrap().unwrap();
    assert_ne!(head, before);
    assert_eq!(remote.branch_tip("main"), head);
}

#[test]
fn the_status_counts_entries_and_unpushed_commits() {
    let (_remote, a, ctx) = started();
    let read = || status(&ctx).unwrap();
    assert_eq!(read().machine_name.as_str(), "Test A");
    assert_eq!(
        (read().tracked, read().last_sync, read().unpushed),
        (0, None, Some(0))
    );
    a.add(&ctx, ".zshrc", b"z\n", 0o600, new_pass());
    assert_eq!(
        (read().tracked, read().last_sync, read().unpushed),
        (1, None, Some(1))
    );
    sync_confirming(&ctx);
    assert_eq!(
        (read().tracked, read().last_sync, read().unpushed),
        (1, Some(1_700_000_000), Some(0))
    );
}

#[test]
fn changes_flow_both_ways() {
    let w = World::new();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(1, 0), pass_and_confirm());
    assert_eq!(plan.send, [home_path(".zshrc")]);
    assert_eq!(w.b.last_subject(), "Update ~/.zshrc");
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );

    let plan = sync_counting(&w.a, &w.a_ctx, &w.remote, commits(0, 1), pass_and_confirm());
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert_eq!(w.a.home_mode(".zshrc"), 0o640, "the entry's mode is used");
    assert_eq!(w.a.recorded_hash(w.zshrc), ContentHash::of(b"zsh 2\n"));
}

#[test]
fn a_home_file_deleted_here_is_written_again() {
    let w = World::new();
    std::fs::remove_file(w.b.home().join(".zshrc")).unwrap();
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

#[test]
fn several_changes_go_in_one_commit() {
    let w = World::new();
    w.b.add(&w.b_ctx, ".gitconfig", b"g 1\n", 0o600, pass());
    sync_confirming(&w.b_ctx);
    sync_confirming(&w.a_ctx);

    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.a.write_home(".gitconfig", b"g 2\n", 0o600);
    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.send.len(), 2);
    assert_eq!(w.a.last_subject(), "Update 2 files");

    sync_confirming(&w.b_ctx);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert_eq!(w.b.read_home(".gitconfig").unwrap(), b"g 2\n");
}

#[test]
fn a_merge_commit_names_the_remote_branch() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", b"a\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    w.b.add(&w.b_ctx, ".b", b"b\n", 0o600, pass());
    // The commit that adds `~/.b` and the merge.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.receive, [home_path(".a")]);
    assert_eq!(w.b.last_subject(), "Merge origin/main");
    assert_eq!(w.b.read_home(".a").unwrap(), b"a\n");
    sync_counting(&w.a, &w.a_ctx, &w.remote, commits(0, 2), pass_and_confirm());
    assert_eq!(w.a.read_home(".b").unwrap(), b"b\n");
}

#[test]
fn a_file_sent_while_the_remote_moved_counts_its_commit_and_the_merge() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", b"a\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    // The commit that sends `~/.zshrc` and the merge.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.send, [home_path(".zshrc")]);
    assert_eq!(w.b.last_subject(), "Merge origin/main");
}

#[test]
fn a_file_sent_after_a_commit_not_pushed_counts_both() {
    let w = World::new();
    w.b.add(&w.b_ctx, ".b", b"b\n", 0o600, pass());
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    // The commit that adds `~/.b` and the one that sends `~/.zshrc`.
    sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 0), pass_and_confirm());
    assert_eq!(w.b.last_subject(), "Update ~/.zshrc");
}

#[test]
fn an_unsupported_remote_format_is_refused() {
    let w = World::new();
    w.remote
        .edit(|work| std::fs::write(work.join("kumo.toml"), "format = 99\n").unwrap());
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::UnsupportedFormat { found: 99 })
    ));
    check();
}

#[test]
fn cancelling_changes_nothing() {
    let (remote, a, a_ctx) = started();
    a.add(&a_ctx, ".zshrc", b"z\n", 0o600, new_pass());
    sync_confirming(&a_ctx);
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    let check = expect_unchanged(&b, &remote);

    let outcome = try_sync(&b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(outcome, SyncOutcome::Cancelled);
    assert_eq!(b.read_home(".zshrc"), None);
    check();

    let cancel = Answer::Passphrase {
        retry: false,
        reply: None,
    };
    assert_eq!(try_sync(&b_ctx, [cancel]).unwrap(), SyncOutcome::Cancelled);
    check();
}

#[test]
fn sealed_keys_made_on_two_machines_are_refused() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    a.add(&a_ctx, ".a", b"a\n", 0o600, new_pass());
    b.add(&b_ctx, ".b", b"b\n", 0o600, new_pass());
    sync_confirming(&b_ctx);
    a.add(&a_ctx, ".c", b"c\n", 0o600, pass());
    let check = expect_unchanged(&a, &remote);
    match try_sync(&a_ctx, []) {
        Err(Error::SealedKeyConflict { add_again }) => assert_eq!(add_again, ["~/.a", "~/.c"]),
        other => panic!("{other:?}"),
    }
    check();
}

#[test]
fn a_sealed_key_made_after_the_merge_base_is_taken() {
    let (remote, a, a_ctx) = started();
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    a.add(&a_ctx, ".a", b"a\n", 0o600, new_pass());
    sync_confirming(&a_ctx);
    sync_confirming(&b_ctx);
    assert_eq!(b.read_home(".a").unwrap(), b"a\n");
}

#[test]
fn an_up_to_date_sync_asks_nothing_and_records_the_time() {
    let w = World::new();
    w.b.mark_last_sync();
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
    assert_eq!(w.b.state().last_sync, Some(1_700_000_000));
}

#[test]
fn an_existing_file_with_the_same_content_only_records_its_hash() {
    let (remote, a, a_ctx) = started();
    let id = a.add(&a_ctx, ".zshrc", b"z\n", 0o640, new_pass());
    sync_confirming(&a_ctx);
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    b.write_home(".zshrc", b"z\n", 0o600);

    let in_step = SyncPlan {
        divergence: Some(commits(0, 0)),
        ..SyncPlan::default()
    };
    assert_eq!(sync_plan(&b_ctx, [pass()]), in_step);
    assert_eq!(b.home_mode(".zshrc"), 0o600, "the file is not rewritten");
    b.assert_no_backups();
    let state = b.state();
    assert_eq!(state.recorded.len(), 1);
    assert_eq!(state.recorded[&id].hash, ContentHash::of(b"z\n"));
    assert_eq!(state.base_commit, b.git().head().unwrap());
    assert_eq!(try_sync(&b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn received_files_name_the_permissions_they_had_and_get() {
    let (remote, a, a_ctx) = started();
    a.add(&a_ctx, ".zshrc", b"z\n", 0o640, new_pass());
    a.add(&a_ctx, ".run", b"r\n", 0o755, pass());
    sync_confirming(&a_ctx);
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    let mode = |m: &str| -> Permissions { m.parse().unwrap() };

    let plan = sync_confirming(&b_ctx);
    let new = |after| Incoming {
        before: None,
        after: mode(after),
    };
    let expected: BTreeMap<_, _> = [
        (home_path(".run"), new("0755")),
        (home_path(".zshrc"), new("0640")),
    ]
    .into();
    assert_eq!(plan.incoming, expected);

    a.write_home(".zshrc", b"z 2\n", 0o640);
    sync_confirming(&a_ctx);
    std::fs::set_permissions(
        b.home().join(".zshrc"),
        std::fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    let plan = sync_confirming(&b_ctx);
    let changed = Incoming {
        before: Some(mode("0600")),
        after: mode("0640"),
    };
    assert_eq!(plan.incoming, [(home_path(".zshrc"), changed)].into());
    assert_eq!(b.home_mode(".zshrc"), 0o640);
}

#[test]
fn a_remote_without_branches_plans_no_commit_counts_and_is_pushed() {
    let w = World::new();
    w.remote.run_git(&["update-ref", "-d", "refs/heads/main"]);
    let state = w.b.state();
    let declined = try_sync(&w.b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(declined, SyncOutcome::Cancelled);
    assert_eq!(w.b.state(), state);
    assert_eq!(w.remote.run_git(&["for-each-ref"]), "");

    let plan = sync_plan(&w.b_ctx, pass_and_confirm());
    assert_eq!(plan.divergence, None);
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
}

#[test]
fn commits_fetched_before_the_remote_was_emptied_are_merged_and_pushed() {
    let w = World::new();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let newest = w.remote.branch_tip("main");
    let decline = || try_sync(&w.b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(decline(), SyncOutcome::Cancelled);
    w.remote.run_git(&["update-ref", "-d", "refs/heads/main"]);
    assert_eq!(decline(), SyncOutcome::Cancelled);

    let plan = sync_plan(&w.b_ctx, pass_and_confirm());
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(plan.divergence, None);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert_eq!(w.remote.branch_tip("main"), newest);
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn a_renamed_remote_branch_stops_the_sync_until_the_local_branch_has_its_name() {
    let w = World::new();
    w.remote.run_git(&["branch", "-m", "main", "trunk"]);
    let tip = w.remote.branch_tip("trunk");
    let state = w.b.state();
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);

    let err = try_sync(&w.b_ctx, []).unwrap_err();
    assert_eq!(
        err.to_string(),
        "the remote has no branch 'main'; it has 'trunk'"
    );
    assert_eq!(w.b.state(), state);
    assert_eq!(w.remote.branch_tip("trunk"), tip);
    assert_eq!(status(&w.b_ctx).unwrap().unpushed, Some(0));
    w.b.assert_clean();

    w.b.run_git(&["branch", "-m", "trunk"]);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".zshrc")]);
    assert_eq!(
        w.remote.branch_tip("trunk"),
        w.b.git().head().unwrap().unwrap()
    );
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn a_remote_without_entries_needs_no_passphrase() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run(&remote);
    assert_eq!(try_sync(&ctx, []).unwrap(), SyncOutcome::UpToDate);
}

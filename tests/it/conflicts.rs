use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kumo::crypto::sealed::SealedKey;
use kumo::crypto::{ContentHash, SecretString};
use kumo::data::entry::{Encryption, EntryId};
use kumo::data::manifest::Manifest;
use kumo::data::{ATTRIBUTES_CONTENTS, MAX_ENTRIES, MAX_STORE_BYTES, MAX_TEXT_BYTES};
use kumo::fs::home::HomePath;
use kumo::git::{CommitId, MAX_BLOB_BYTES};
use kumo::ops::files::{Changes, NewFile, apply, list_files};
use kumo::sync::{
    Choice, ConflictKind, Ctx, Resolved, Session, SyncOutcome, status, tracked_entries,
};
use kumo::{Error, Source};

use crate::support::{
    Answer, FOLDER, Machine, RawEntry, RawTreeItem, Remote, ScriptedPrompts, World,
    assert_no_merge, comment_manifest, commits, dotenv_values, expect_unchanged, home_path,
    item_named, many_assignments, new_pass, pass, pass_and_confirm, point_main_at, put_item,
    resolving, same_entries, set_entries, started, sync_confirming, sync_counting, sync_plan,
    test_kdf, try_sync, try_sync_failing,
};

/// `rel`, a conflict of `kind`, resolved with `choice`, removed or not.
fn kept(rel: &str, kind: ConflictKind, choice: Choice, removed: bool) -> Resolved {
    Resolved {
        path: home_path(rel),
        kind,
        choice,
        removed,
    }
}

/// A sent `from a`; B changed its home file to `from b` without syncing.
fn both_edited() -> World {
    let w = World::new();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"from b\n", 0o600);
    w
}

#[test]
fn keeping_the_synced_version_backs_up_this_machines_file() {
    let w = both_edited();
    let plan = sync_counting(
        &w.b,
        &w.b_ctx,
        &w.remote,
        commits(0, 1),
        resolving(".zshrc", Choice::Theirs),
    );
    assert_eq!(
        plan.resolved,
        [kept(".zshrc", ConflictKind::Home, Choice::Theirs, false)]
    );
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.b.backup_folders(), [FOLDER]);
    assert_eq!(w.b.only_backup(".zshrc"), b"from b\n");
    assert_eq!(try_sync(&w.a_ctx, []).unwrap(), SyncOutcome::UpToDate);
    w.agree(b"from a\n");
}

#[test]
fn keeping_this_machines_file_sends_it_through_a_merge() {
    let w = both_edited();
    // The commit that sends `~/.zshrc` and the merge.
    let answers = resolving(".zshrc", Choice::Mine);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), answers);
    assert_eq!(plan.send, [home_path(".zshrc")]);
    assert_eq!(
        plan.resolved,
        [kept(".zshrc", ConflictKind::Home, Choice::Mine, false)]
    );
    w.b.assert_no_backups();
    assert_eq!(w.b.last_subject(), "Merge origin/main");
    let parents = w.b.run_git(&["rev-list", "--parents", "-1", "HEAD"]);
    assert_eq!(parents.split_whitespace().count(), 3, "a merge commit");
    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.a.only_backup(".zshrc"), b"from a\n");
    w.agree(b"from b\n");
}

#[test]
fn the_question_shows_both_versions_and_their_entries() {
    let w = both_edited();
    let check = expect_unchanged(&w.b, &w.remote);
    let inspect = Box::new(|conflict: &kumo::sync::Conflict| {
        assert_eq!(conflict.kind, ConflictKind::Home);
        let mine = conflict.mine.as_ref().unwrap();
        let theirs = conflict.theirs.as_ref().unwrap();
        assert_eq!(mine.bytes, b"from b\n");
        assert_eq!(theirs.bytes, b"from a\n");
        assert_eq!(mine.entry, theirs.entry);
        assert!(!conflict.first_sync, "synced before");
    });
    let answers = [pass(), Answer::Inspect(inspect, None)];
    assert_eq!(try_sync(&w.b_ctx, answers).unwrap(), SyncOutcome::Cancelled);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
    check();
}

#[test]
fn cancelling_after_choosing_changes_nothing() {
    let w = both_edited();
    let check = expect_unchanged(&w.b, &w.remote);
    let answers = [
        pass(),
        Answer::Choose(".zshrc", Some(Choice::Mine)),
        Answer::Confirm(false),
    ];
    assert_eq!(try_sync(&w.b_ctx, answers).unwrap(), SyncOutcome::Cancelled);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
    check();
}

#[test]
fn a_backup_that_cannot_be_made_stops_the_write() {
    let w = both_edited();
    let backups = w.b.env.paths().backups;
    let during = Box::new(move || std::fs::write(backups, b"not a folder\n").unwrap());
    let answers = [
        pass(),
        Answer::Choose(".zshrc", Some(Choice::Theirs)),
        Answer::ConfirmAfter(during, true),
    ];
    let failure = try_sync_failing(&w.b_ctx, answers).unwrap_err();
    assert!(matches!(failure.error, Error::Io { .. }), "{failure:?}");
    assert_eq!(failure.backups, None);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
    assert_ne!(w.b.state().base_commit, w.b.git().head().unwrap());
    assert_no_merge(&w.b);
}

#[test]
fn one_conflict_does_not_hold_up_the_other_entries() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", b"a 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    w.a.write_home(".a", b"a 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"from b\n", 0o600);

    sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(w.b.read_home(".a").unwrap(), b"a 2\n");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from a\n");
}

/// B committed `from b` but could not push it; A then sent `from a`.
fn committed_differently() -> World {
    let w = World::new();
    w.commit_unpushed_on_b(".zshrc", b"from b\n", 0o600);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    w
}

#[test]
fn this_machines_file_kept_as_at_the_merge_base_reaches_the_remote() {
    let w = World::new();
    // The NUL byte keeps the versions from merging, so kumo asks.
    w.commit_unpushed_on_b(".zshrc", b"from \0 b\n", 0o640);
    w.a.write_home(".zshrc", b"from \0 b\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"zsh 1\n", 0o640);
    // The commit of b, the commit that sends `~/.zshrc`, and the merge commit.
    let answers = resolving(".zshrc", Choice::Mine);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), answers);
    assert_eq!(
        plan.resolved,
        [kept(".zshrc", ConflictKind::Home, Choice::Mine, false)]
    );
    sync_confirming(&w.a_ctx);
    w.agree(b"zsh 1\n");
}

#[test]
fn entries_committed_differently_keep_the_chosen_version() {
    for (choice, kept) in [(Choice::Theirs, b"from a\n"), (Choice::Mine, b"from b\n")] {
        let w = committed_differently();
        let inspect = Box::new(|conflict: &kumo::sync::Conflict| {
            assert_eq!(conflict.kind, ConflictKind::Repository);
            assert_eq!(conflict.mine.as_ref().unwrap().bytes, b"from b\n");
            assert_eq!(conflict.theirs.as_ref().unwrap().bytes, b"from a\n");
        });
        let answers = [
            pass(),
            Answer::Inspect(inspect, Some(choice)),
            Answer::Confirm(true),
        ];
        // The commit of b and the merge.
        sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), answers);
        if choice == Choice::Theirs {
            assert_eq!(
                w.b.only_backup(".zshrc"),
                b"from b\n",
                "backed up though committed"
            );
        } else {
            w.b.assert_no_backups();
        }
        assert_eq!(w.b.last_subject(), "Merge origin/main");
        sync_confirming(&w.a_ctx);
        w.agree(kept);
    }
}

#[test]
fn a_home_file_edited_after_its_commit_is_kept_or_backed_up() {
    for choice in [Choice::Theirs, Choice::Mine] {
        let w = committed_differently();
        w.b.write_home(".zshrc", b"edited b\n", 0o600);
        let inspect = Box::new(|conflict: &kumo::sync::Conflict| {
            assert_eq!(conflict.kind, ConflictKind::Repository);
            assert_eq!(conflict.mine.as_ref().unwrap().bytes, b"edited b\n");
        });
        let answers = [
            pass(),
            Answer::Inspect(inspect, Some(choice)),
            Answer::Confirm(true),
        ];
        let sent = u32::from(choice == Choice::Mine);
        let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2 + sent, 1), answers);
        sync_confirming(&w.a_ctx);
        match choice {
            Choice::Theirs => {
                assert_eq!(
                    plan.resolved,
                    [kept(".zshrc", ConflictKind::Repository, choice, false)]
                );
                assert_eq!(w.b.only_backup(".zshrc"), b"edited b\n");
                w.agree(b"from a\n");
            }
            Choice::Mine => {
                assert_eq!(plan.send, [home_path(".zshrc")]);
                assert_eq!(
                    plan.resolved,
                    [kept(".zshrc", ConflictKind::Repository, choice, false)]
                );
                w.b.assert_no_backups();
                w.agree(b"edited b\n");
            }
        }
    }
}

#[test]
fn conflicts_are_asked_in_path_order_and_cancelling_the_second_changes_nothing() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", b"a 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.commit_unpushed_on_b(".zshrc", b"from b\n", 0o600);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    w.a.write_home(".a", b"a 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".a", b"b 2\n", 0o600);

    let check = expect_unchanged(&w.b, &w.remote);
    let first = Box::new(|conflict: &kumo::sync::Conflict| {
        assert_eq!(conflict.path(), &home_path(".a"));
        assert_eq!(conflict.kind, ConflictKind::Home);
    });
    let second = Box::new(|conflict: &kumo::sync::Conflict| {
        assert_eq!(conflict.path(), &home_path(".zshrc"));
        assert_eq!(conflict.kind, ConflictKind::Repository);
    });
    let answers = [
        pass(),
        Answer::Inspect(first, Some(Choice::Theirs)),
        Answer::Inspect(second, None),
    ];
    assert_eq!(try_sync(&w.b_ctx, answers).unwrap(), SyncOutcome::Cancelled);
    assert_eq!(w.b.read_home(".a").unwrap(), b"b 2\n");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
    w.b.assert_no_backups();
    check();
}

/// Removes the entry `id` on `m` in a commit it does not push.
fn remove_entry_unpushed(m: &Machine, id: EntryId) {
    m.run_git(&[
        "rm",
        "--quiet",
        &format!("entries/{id}.toml"),
        &format!("store/{id}"),
    ]);
    m.run_git(&["commit", "--quiet", "-m", "Remove"]);
}

/// B removed the `~/.zshrc` entry in a commit it did not push; A then sent `from a`.
fn removed_here_changed_there() -> World {
    let w = World::new();
    remove_entry_unpushed(&w.b, w.zshrc);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    w
}

#[test]
fn an_entry_removed_here_and_changed_there_can_come_back() {
    let w = removed_here_changed_there();
    let home = w.b.read_home(".zshrc").unwrap();
    let inspect = Box::new(move |conflict: &kumo::sync::Conflict| {
        assert!(conflict.mine.is_none());
        assert_eq!(conflict.path(), &home_path(".zshrc"));
        assert_eq!(conflict.home_file.as_deref(), Some(home.as_slice()));
    });
    let answers = [
        pass(),
        Answer::Inspect(inspect, Some(Choice::Theirs)),
        Answer::Confirm(true),
    ];
    let plan = sync_plan(&w.b_ctx, answers);
    assert_eq!(
        plan.resolved,
        [kept(
            ".zshrc",
            ConflictKind::Repository,
            Choice::Theirs,
            false
        )]
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from a\n");
    assert_eq!(w.b.only_backup(".zshrc"), b"zsh 1\n");
    sync_confirming(&w.a_ctx);
    w.agree(b"from a\n");
}

#[test]
fn an_entry_removed_here_without_its_home_file_has_none_to_compare() {
    let w = removed_here_changed_there();
    std::fs::remove_file(w.b.home().join(".zshrc")).unwrap();
    let inspect = Box::new(|conflict: &kumo::sync::Conflict| {
        assert!(conflict.mine.is_none());
        assert_eq!(conflict.home_file, None);
    });
    let answers = [pass(), Answer::Inspect(inspect, None)];
    assert_eq!(try_sync(&w.b_ctx, answers).unwrap(), SyncOutcome::Cancelled);
}

#[test]
fn an_entry_removed_here_and_changed_there_can_stay_removed() {
    let w = removed_here_changed_there();
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Mine));
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert_eq!(
        plan.resolved,
        [kept(".zshrc", ConflictKind::Repository, Choice::Mine, true)]
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    assert!(w.b.state().recorded.is_empty());
    let plan = sync_plan(&w.a_ctx, [Answer::Confirm(true)]);
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"from a\n");
}

#[test]
fn an_entry_changed_here_and_removed_there() {
    for choice in [Choice::Mine, Choice::Theirs] {
        let w = World::new();
        w.commit_unpushed_on_b(".zshrc", b"from b\n", 0o600);
        remove_on_remote(&w);
        let inspect = Box::new(|conflict: &kumo::sync::Conflict| {
            assert!(conflict.theirs.is_none());
            assert_eq!(conflict.home_file, None);
        });
        let answers = [
            pass(),
            Answer::Inspect(inspect, Some(choice)),
            Answer::Confirm(true),
        ];
        let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), answers);
        assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
        assert_no_merge(&w.b);
        let removed = choice == Choice::Theirs;
        assert_eq!(
            plan.resolved,
            [kept(".zshrc", ConflictKind::Repository, choice, removed)]
        );
        w.b.assert_no_backups();
        match choice {
            Choice::Theirs => {
                assert_eq!(plan.forget, [home_path(".zshrc")]);
                assert!(plan.forget_edited.is_empty(), "a resolved forget");
            }
            Choice::Mine => {
                let plan = sync_confirming(&w.a_ctx);
                assert_eq!(plan.receive, [home_path(".zshrc")]);
                w.agree(b"from b\n");
            }
        }
    }
}

#[test]
fn an_entry_this_mac_removed_and_another_kept_is_tracked_again_when_the_file_matches() {
    let w = World::new();
    w.commit_unpushed_on_b(".zshrc", b"from b\n", 0o600);
    remove_entry_unpushed(&w.a, w.zshrc);
    let plan = sync_plan(&w.a_ctx, [Answer::Confirm(true)]);
    assert_eq!(plan.tracked_again, Vec::<HomePath>::new());
    sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Mine));

    w.a.write_home(".zshrc", b"from b\n", 0o600);
    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.tracked_again, [home_path(".zshrc")]);
    assert_eq!(plan.receive, Vec::<HomePath>::new());
    w.a.assert_no_backups();
    w.agree(b"from b\n");

    w.b.add(&w.b_ctx, ".x", b"x\n", 0o600, pass());
    sync_confirming(&w.b_ctx);
    w.a.write_home(".x", b"x\n", 0o600);
    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(
        plan.tracked_again,
        Vec::<HomePath>::new(),
        "never tracked on this Mac"
    );
    assert_eq!(plan.receive, Vec::<HomePath>::new());
}

#[test]
fn a_different_file_on_the_first_sync_is_asked_about() {
    for choice in [Choice::Mine, Choice::Theirs] {
        let (remote, a, a_ctx) = started();
        a.add(&a_ctx, ".zshrc", b"from a\n", 0o600, new_pass());
        sync_confirming(&a_ctx);
        let b = Machine::new("Test B");
        let b_ctx = b.first_run(&remote);
        b.write_home(".zshrc", b"from b\n", 0o600);

        let sent = u32::from(choice == Choice::Mine);
        let first_sync = Box::new(|conflict: &kumo::sync::Conflict| assert!(conflict.first_sync));
        let answers = [
            pass(),
            Answer::Inspect(first_sync, Some(choice)),
            Answer::Confirm(true),
        ];
        let plan = sync_counting(&b, &b_ctx, &remote, commits(sent, 0), answers);
        assert_eq!(plan.resolved[0].kind, ConflictKind::Home);
        match choice {
            Choice::Mine => {
                assert_eq!(plan.send, [home_path(".zshrc")]);
                assert_eq!(b.read_home(".zshrc").unwrap(), b"from b\n");
            }
            Choice::Theirs => {
                assert_eq!(b.read_home(".zshrc").unwrap(), b"from a\n");
                assert_eq!(b.only_backup(".zshrc"), b"from b\n");
            }
        }
        assert_no_merge(&b);
    }
}

/// C, a machine that cloned the remote when `~/.bashrc` was `bash 1` and `~/.zshrc` was `zsh 1` and
/// has not synced since, with `~/.zshrc` as in its `HEAD`; A then sent `bash 2` and `zsh 2`.
fn cloned_before_a_change() -> (World, Machine, Ctx) {
    let w = World::new();
    w.a.add(&w.a_ctx, ".bashrc", b"bash 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    let c = Machine::new("Test C");
    let c_ctx = c.first_run(&w.remote);
    c.write_home(".zshrc", b"zsh 1\n", 0o640);
    w.a.write_home(".bashrc", b"bash 2\n", 0o600);
    w.a.write_home(".zshrc", b"zsh 2\n", 0o640);
    sync_confirming(&w.a_ctx);
    (w, c, c_ctx)
}

/// Answers the passphrase question, keeps `~/.bashrc` and `~/.zshrc` of this machine and confirms.
fn keep_both() -> [Answer; 4] {
    [
        pass(),
        Answer::Choose(".bashrc", Some(Choice::Mine)),
        Answer::Choose(".zshrc", Some(Choice::Mine)),
        Answer::Confirm(true),
    ]
}

#[test]
fn a_kept_file_that_head_already_has_needs_only_the_merge() {
    let (w, c, c_ctx) = cloned_before_a_change();
    let head = c.git().head().unwrap().unwrap();
    let upstream = w.remote.branch_tip("main");

    let answers = resolving(".zshrc", Choice::Mine);
    let plan = sync_counting(&c, &c_ctx, &w.remote, commits(1, 1), answers);
    assert_eq!(
        plan.resolved,
        [kept(".zshrc", ConflictKind::Home, Choice::Mine, false)]
    );
    assert_eq!(c.last_subject(), "Merge origin/main");
    let parents = c.run_git(&["log", "-1", "--format=%P"]);
    assert_eq!(
        parents.trim_end(),
        format!("{} {}", head.as_str(), upstream.as_str())
    );
    assert_eq!(c.read_home(".zshrc").unwrap(), b"zsh 1\n");
    assert_eq!(c.read_home(".bashrc").unwrap(), b"bash 2\n");
    assert_eq!(c.recorded_hash(w.zshrc), ContentHash::of(b"zsh 1\n"));
    c.assert_no_backups();
    assert_no_merge(&c);
    assert_eq!(try_sync(&c_ctx, []).unwrap(), SyncOutcome::UpToDate);

    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

#[test]
fn a_kept_file_that_head_already_has_is_not_in_the_commit_of_the_others() {
    // The edited file is asked about first, then second.
    for (bashrc, zshrc, sent) in [
        ("bash from c\n", "zsh 1\n", "Update ~/.bashrc"),
        ("bash 1\n", "zsh from c\n", "Update ~/.zshrc"),
    ] {
        let (w, c, c_ctx) = cloned_before_a_change();
        c.write_home(".bashrc", bashrc.as_bytes(), 0o600);
        c.write_home(".zshrc", zshrc.as_bytes(), 0o640);
        sync_counting(&c, &c_ctx, &w.remote, commits(2, 1), keep_both());
        let subject = c.run_git(&["log", "-1", "--format=%s", "HEAD^1"]);
        assert_eq!(subject.trim_end(), sent);
        sync_confirming(&w.a_ctx);
        assert_eq!(w.a.read_home(".bashrc").unwrap(), bashrc.as_bytes());
        assert_eq!(w.a.read_home(".zshrc").unwrap(), zshrc.as_bytes());
    }
}

#[test]
fn a_kept_file_that_head_already_has_is_asked_about_again_when_the_merge_stops() {
    let (w, c, c_ctx) = cloned_before_a_change();
    c.write_home(".bashrc", b"bash c\n", 0o600);
    w.remote.edit(|work| comment_manifest(work, "theirs"));
    comment_manifest(&c.repo(), "mine");
    c.run_git(&["commit", "--quiet", "-am", "Comment"]);
    for _ in 0..2 {
        assert_eq!(
            try_sync(&c_ctx, keep_both()).unwrap(),
            SyncOutcome::NonEntryConflict
        );
        assert_eq!(c.last_subject(), "Update ~/.bashrc");
        assert!(!c.state().recorded.contains_key(&w.zshrc));
        assert_eq!(c.read_home(".zshrc").unwrap(), b"zsh 1\n");
        assert_no_merge(&c);
    }
}

#[test]
fn a_merge_that_cannot_be_committed_for_lack_of_an_identity_is_undone() {
    let w = World::new();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    comment_manifest(&w.b.repo(), "b");
    w.b.run_git(&["commit", "--quiet", "-am", "Comment"]);
    let World { b, b_ctx, .. } = w;
    let head = b.git().head().unwrap();
    drop(b_ctx);
    let ctx = b.open_without_identity().unwrap();

    let result = try_sync(&ctx, pass_and_confirm());
    assert!(
        matches!(result, Err(Error::GitIdentityMissing)),
        "{result:?}"
    );
    assert_eq!(b.git().head().unwrap(), head);
    assert_eq!(b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    assert_no_merge(&b);
    b.assert_clean();
}

#[test]
fn a_recorded_hash_for_another_path_is_not_used() {
    let w = World::new();
    let mut state = w.b.state();
    state.record(w.zshrc, &home_path(".moved"), ContentHash::of(b"zsh 1\n"));
    state.save(w.b_ctx.paths()).unwrap();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);

    let first_sync = Box::new(|conflict: &kumo::sync::Conflict| {
        assert!(conflict.first_sync, "recorded for another path");
    });
    let answers = [
        pass(),
        Answer::Inspect(first_sync, Some(Choice::Theirs)),
        Answer::Confirm(true),
    ];
    sync_plan(&w.b_ctx, answers);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from a\n");
    assert_eq!(w.b.only_backup(".zshrc"), b"zsh 1\n");
}

#[test]
fn a_missing_base_commit_does_not_lose_the_recorded_hashes() {
    let w = World::new();
    let mut state = w.b.state();
    state.base_commit = Some("0".repeat(40).parse::<CommitId>().unwrap());
    state.save(w.b_ctx.paths()).unwrap();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from a\n");
    assert_eq!(w.b.state().base_commit, w.b.git().head().unwrap());
}

/// Removes the `~/.zshrc` entry from the remote.
fn remove_on_remote(w: &World) {
    let id = w.zshrc;
    w.remote.edit(|work| {
        std::fs::remove_file(work.join(format!("entries/{id}.toml"))).unwrap();
        std::fs::remove_file(work.join(format!("store/{id}"))).unwrap();
    });
}

#[test]
fn an_entry_removed_on_the_remote_is_forgotten_and_its_file_kept() {
    let w = World::new();
    remove_on_remote(&w);
    let answers = [Answer::Confirm(true)];
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(0, 1), answers);
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    let state = w.b.state();
    assert!(state.recorded.is_empty());
    assert_eq!(state.base_commit, w.b.git().head().unwrap());
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn the_same_path_added_on_two_machines_stops_with_guidance() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".dup", b"a\n", 0o600, pass());
    w.b.add(&w.b_ctx, ".dup", b"b\n", 0o600, pass());
    sync_confirming(&w.b_ctx);
    let check = expect_unchanged(&w.a, &w.remote);
    let err = try_sync(&w.a_ctx, []).unwrap_err();
    assert!(
        matches!(&err, Error::DuplicateEntry { path } if path == "~/.dup"),
        "{err}"
    );
    assert!(err.to_string().contains("stop tracking"), "{err}");
    check();
}

#[test]
fn the_same_path_added_on_two_machines_syncs_once_one_stops_tracking_it() {
    let w = World::new();
    let dup = w.a.add(&w.a_ctx, ".dup", b"a\n", 0o600, pass());
    w.b.add(&w.b_ctx, ".dup", b"b\n", 0o600, pass());
    sync_confirming(&w.b_ctx);
    let err = try_sync(&w.a_ctx, []).unwrap_err();
    assert!(matches!(err, Error::DuplicateEntry { .. }), "{err}");

    let changes = Changes {
        untrack: vec![dup],
        add: Vec::new(),
    };
    let mut prompts = ScriptedPrompts::new([]);
    apply(&w.a_ctx, &mut Session::default(), &mut prompts, &changes)
        .unwrap()
        .unwrap();
    let answers = resolving(".dup", Choice::Theirs);
    let plan = sync_counting(&w.a, &w.a_ctx, &w.remote, commits(3, 1), answers);
    assert_eq!(plan.resolved.len(), 1, "{:?}", plan.resolved);
    assert_eq!(w.a.read_home(".dup").unwrap(), b"b\n");
    assert_eq!(w.a.only_backup(".dup"), b"a\n");
    let entries = tracked_entries(&w.a_ctx).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(!entries.contains_key(&dup));
    let (b_dup, _) = entries
        .iter()
        .find(|(id, _)| **id != w.zshrc)
        .expect("the entry of B");
    assert_eq!(w.a.recorded_hash(*b_dup), ContentHash::of(b"b\n"));
    assert_no_merge(&w.a);
    w.a.assert_clean();
    assert_eq!(w.a.state().base_commit, w.a.git().head().unwrap());
    assert_eq!(try_sync(&w.a_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn two_entries_for_one_file_through_a_hard_link_stop() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".x", b"x\n", 0o600, pass());
    w.a.add(&w.a_ctx, ".y", b"x\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    w.b.write_home(".x", b"x\n", 0o600);
    std::fs::hard_link(w.b.home().join(".x"), w.b.home().join(".y")).unwrap();
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::DuplicateEntry { .. })
    ));
    check();
}

#[test]
fn a_conflict_outside_the_entries_is_aborted_and_keeps_the_local_commit() {
    let w = World::new();
    // Both sides add a different comment to `kumo.toml`.
    w.remote.edit(|work| comment_manifest(work, "theirs"));
    comment_manifest(&w.b.repo(), "mine");
    w.b.run_git(&["commit", "--quiet", "-am", "Comment"]);
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.b.mark_last_sync();
    let tip = w.remote.branch_tip("main");
    // The `Update` commit is made on the `Comment` commit, not on the base, so the base stays.
    let base = w.b.state().base_commit;

    for _ in 0..2 {
        let outcome = try_sync(&w.b_ctx, pass_and_confirm()).unwrap();
        assert_eq!(outcome, SyncOutcome::NonEntryConflict);
        assert_eq!(w.b.last_subject(), "Update ~/.zshrc");
        assert_eq!(w.b.git().operation_in_progress().unwrap(), None);
        assert_no_merge(&w.b);
        w.b.assert_clean();
        assert_eq!(w.remote.branch_tip("main"), tip);
        let state = w.b.state();
        assert_eq!(state.recorded[&w.zshrc].hash, ContentHash::of(b"zsh 2\n"));
        assert_eq!(state.base_commit, base);
        assert_eq!(state.last_sync, Some(1));
    }
}

#[test]
fn a_remote_with_unrelated_history_is_refused() {
    let w = World::new();
    let orphan: CommitId = w
        .remote
        .run_git(&[
            "-c",
            "user.name=Test Other",
            "-c",
            "user.email=test.other@example.com",
            "commit-tree",
            "main^{tree}",
            "-m",
            "Orphan",
        ])
        .trim_end()
        .parse()
        .unwrap();
    w.remote.reset_branch(&orphan);
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::UnrelatedHistories)
    ));
    check();
}

#[test]
fn a_remote_without_kumo_toml_is_refused() {
    let w = World::new();
    w.remote
        .edit(|work| std::fs::remove_file(work.join("kumo.toml")).unwrap());
    let check = expect_unchanged(&w.b, &w.remote);
    assert!(matches!(try_sync(&w.b_ctx, []), Err(Error::NotADataRepo)));
    check();
}

/// Applies `change` to the remote, then checks that B's sync, answering `answers`, fails with
/// `expected` before changing anything.
fn tampering_is_refused(
    change: impl FnOnce(&Path),
    answers: Vec<Answer>,
    expected: fn(&Error) -> bool,
) {
    refused_after(|remote| remote.edit(change), answers, expected);
}

/// Runs `tamper` on the remote, then checks that B's sync, answering `answers`, fails with
/// `expected` before changing anything.
fn refused_after(tamper: impl FnOnce(&Remote), answers: Vec<Answer>, expected: fn(&Error) -> bool) {
    refused_on(&World::new(), tamper, answers, expected);
}

/// [`refused_after`] on `w`, whose remote branch then goes back to where it was, so that `w`
/// serves the next case.
fn refused_on(
    w: &World,
    tamper: impl FnOnce(&Remote),
    answers: Vec<Answer>,
    expected: fn(&Error) -> bool,
) {
    let tip = w.remote.branch_tip("main");
    tamper(&w.remote);
    let check = expect_unchanged(&w.b, &w.remote);
    let err = try_sync(&w.b_ctx, answers).unwrap_err();
    assert!(expected(&err), "{err}");
    check();
    assert_eq!(w.b.read_home(".evil"), None);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    w.remote.reset_branch(&tip);
}

/// [`tampering_is_refused`] for a change that is found only once the stores are decoded with the
/// passphrase.
fn tampering_is_refused_with_the_key(change: impl FnOnce(&Path)) {
    tampering_is_refused(change, vec![pass()], |err| {
        matches!(err, Error::CorruptStore)
    });
}

/// [`tampering_is_refused`] for a change that is found before the passphrase is asked.
fn tampering_is_refused_before_the_key(change: impl FnOnce(&Path), expected: fn(&Error) -> bool) {
    tampering_is_refused(change, Vec::new(), expected);
}

/// The only file in `dir` of `work`.
fn only_file(work: &Path, dir: &str) -> PathBuf {
    let mut items = std::fs::read_dir(work.join(dir)).unwrap();
    let path = items.next().unwrap().unwrap().path();
    assert!(items.next().is_none());
    path
}

/// Replaces `from` with `to` in the only entry file in `work`.
fn edit_entry(work: &Path, from: &str, to: &str) {
    let file = only_file(work, "entries");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{text}");
    std::fs::write(&file, text.replace(from, to)).unwrap();
}

#[test]
fn a_moved_entry_is_refused() {
    tampering_is_refused_with_the_key(|work| edit_entry(work, "\"~/.zshrc\"", "\"~/.evil\""));
}

#[test]
fn changed_permissions_are_refused() {
    tampering_is_refused_with_the_key(|work| edit_entry(work, "\"0640\"", "\"0644\""));
}

#[test]
fn a_none_entry_with_a_forged_mac_is_refused() {
    tampering_is_refused_with_the_key(|work| {
        let id = "0000000000ff";
        std::fs::write(
            work.join(format!("entries/{id}.toml")),
            "path = \"~/.evil\"\npermissions = \"0600\"\nencryption = \"none\"\n",
        )
        .unwrap();
        let store = [&b"KUMO1N"[..], &[0; 32], b"payload\n"].concat();
        std::fs::write(work.join(format!("store/{id}")), store).unwrap();
    });
}

#[test]
fn a_corrupt_store_is_refused() {
    tampering_is_refused_with_the_key(|work| {
        let file = only_file(work, "store");
        let mut bytes = std::fs::read(&file).unwrap();
        *bytes.last_mut().unwrap() ^= 1;
        std::fs::write(&file, bytes).unwrap();
    });
}

/// Whether `err` refuses a sealed key that the remote changed.
fn remote_key_changed(err: &Error) -> bool {
    matches!(err, Error::RemoteKeyChanged)
}

#[test]
fn a_sealed_key_removed_on_the_remote_is_refused() {
    tampering_is_refused_before_the_key(
        |work| std::fs::write(work.join("kumo.toml"), "format = 1\n").unwrap(),
        remote_key_changed,
    );
}

#[test]
fn a_sealed_key_removed_with_every_entry_on_the_remote_is_refused() {
    tampering_is_refused_before_the_key(
        |work| {
            for dir in ["entries", "store"] {
                std::fs::remove_dir_all(work.join(dir)).unwrap();
            }
            std::fs::write(work.join("kumo.toml"), "format = 1\n").unwrap();
        },
        remote_key_changed,
    );
}

#[test]
fn another_sealed_key_on_the_remote_is_refused() {
    tampering_is_refused_before_the_key(
        |work| {
            let (sealed_key, _) =
                SealedKey::create(&SecretString::from("other"), test_kdf()).unwrap();
            let manifest = Manifest {
                sealed_key: Some(sealed_key),
            };
            std::fs::write(work.join("kumo.toml"), manifest.to_toml().unwrap()).unwrap();
        },
        remote_key_changed,
    );
}

#[test]
fn a_sealed_key_with_a_changed_ciphertext_on_the_remote_is_refused() {
    tampering_is_refused_before_the_key(
        |work| {
            let path = work.join("kumo.toml");
            let text = std::fs::read_to_string(&path).unwrap();
            let field = "ciphertext = \"";
            let at = text.find(field).unwrap() + field.len();
            let changed = if text.as_bytes()[at] == b'A' {
                "B"
            } else {
                "A"
            };
            let text = format!("{}{changed}{}", &text[..at], &text[at + 1..]);
            assert!(Manifest::from_toml(text.as_bytes()).is_ok(), "{text}");
            std::fs::write(&path, text).unwrap();
        },
        remote_key_changed,
    );
}

#[test]
fn an_entry_without_a_store_is_refused() {
    tampering_is_refused_before_the_key(
        |work| std::fs::remove_file(only_file(work, "store")).unwrap(),
        |err| {
            matches!(
                err,
                Error::InvalidRepoLayout {
                    from: Source::Remote,
                    ..
                }
            )
        },
    );
}

#[test]
fn a_remote_with_linked_entries_and_store_is_refused() {
    tampering_is_refused_before_the_key(
        |work| {
            for dir in ["entries", "store"] {
                std::fs::remove_dir_all(work.join(dir)).unwrap();
                std::os::unix::fs::symlink("missing", work.join(dir)).unwrap();
            }
        },
        |err| layout_refused(err, "entries/ is a file, a symlink or a submodule"),
    );
}

#[test]
fn a_remote_with_a_linked_store_is_refused() {
    tampering_is_refused_before_the_key(
        |work| {
            std::fs::remove_dir_all(work.join("store")).unwrap();
            std::os::unix::fs::symlink("missing", work.join("store")).unwrap();
        },
        |err| layout_refused(err, "store/ is a file, a symlink or a submodule"),
    );
}

/// Whether `err` refuses the layout of a commit from the remote for `reason`.
fn layout_refused(err: &Error, reason: &str) -> bool {
    matches!(err, Error::InvalidRepoLayout { reason: r, from: Source::Remote } if *r == reason)
}

/// [`refused_on`] `w` after the commit [`Remote::commit_top`] makes with `change`, before the
/// passphrase is asked.
fn tree_tampering_is_refused(
    w: &World,
    change: impl FnOnce(&Remote, &mut Vec<RawTreeItem>),
    expected: fn(&Error) -> bool,
) {
    refused_on(
        w,
        |remote| drop(remote.commit_top(change)),
        Vec::new(),
        expected,
    );
}

/// [`tree_tampering_is_refused`] with the entries `added(remote)` in place of those at `main`.
fn entries_are_refused(
    w: &World,
    added: impl FnOnce(&Remote) -> Vec<RawEntry>,
    expected: fn(&Error) -> bool,
) {
    tree_tampering_is_refused(
        w,
        |remote, top| {
            let added = added(remote);
            set_entries(remote, top, None, &added);
        },
        expected,
    );
}

/// [`refused_on`] `w` after `change` to a clone of the remote, before the passphrase is asked.
fn edit_is_refused(w: &World, change: impl FnOnce(&Path), expected: fn(&Error) -> bool) {
    refused_on(w, |remote| remote.edit(change), Vec::new(), expected);
}

/// Whether `err` is the [`Error::Parse`] of an entry file, which only a sync that passed the
/// checks of the layout reaches.
fn parsed_an_entry(err: &Error) -> bool {
    matches!(err, Error::Parse { file, .. } if file.starts_with("entries/"))
}

/// A change to a clone of the remote and the error it must give.
type Tampering = (fn(&Path), fn(&Error) -> bool);

#[test]
fn a_remote_with_another_file_or_folder_at_the_top_is_refused() {
    let cases: [Tampering; 3] = [
        (
            |work| std::fs::write(work.join("README"), "x\n").unwrap(),
            |err| matches!(err, Error::UnexpectedTopLevel { name, from: Source::Remote } if name == "README"),
        ),
        (
            |work| {
                std::fs::create_dir(work.join("docs")).unwrap();
                std::fs::write(work.join("docs/x"), "x\n").unwrap();
            },
            |err| matches!(err, Error::UnexpectedTopLevel { name, .. } if name == "docs"),
        ),
        (
            |work| std::os::unix::fs::symlink("kumo.toml", work.join("link")).unwrap(),
            |err| matches!(err, Error::UnexpectedTopLevel { name, .. } if name == "link"),
        ),
    ];
    let w = World::new();
    for (change, expected) in cases {
        edit_is_refused(&w, change, expected);
    }
}

#[test]
fn a_remote_with_a_submodule_or_another_case_of_a_name_is_refused() {
    let w = World::new();
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let commit = remote.branch_tip("main");
            top.push(RawTreeItem::new("160000", commit.as_str(), "module"));
        },
        |err| matches!(err, Error::UnexpectedTopLevel { name, .. } if name == "module"),
    );
    tree_tampering_is_refused(
        &w,
        |_, top| {
            let manifest = item_named(top, "kumo.toml");
            top.push(RawTreeItem::new("100644", &manifest.id, "Kumo.toml"));
        },
        |err| matches!(err, Error::UnexpectedTopLevel { name, .. } if name == "Kumo.toml"),
    );
    let module = |dir: &'static str| {
        move |_: &Remote, top: &mut Vec<RawTreeItem>| {
            let missing = "1234567890123456789012345678901234567890";
            put_item(top, RawTreeItem::new("160000", missing, dir));
        }
    };
    tree_tampering_is_refused(&w, module("entries"), |err| {
        layout_refused(err, "entries/ is a file, a symlink or a submodule")
    });
    tree_tampering_is_refused(&w, module("store"), |err| {
        layout_refused(err, "store/ is a file, a symlink or a submodule")
    });
}

#[test]
fn a_remote_with_other_attributes_is_refused() {
    let cases: [fn(&Path); 6] = [
        |work| std::fs::remove_file(work.join(".gitattributes")).unwrap(),
        |work| std::fs::write(work.join(".gitattributes"), "* filter=lfs\n").unwrap(),
        // The same length as the file kumo writes, so only its contents differ.
        |work| std::fs::write(work.join(".gitattributes"), "store/* BINARY\n").unwrap(),
        |work| std::fs::write(work.join(".gitattributes"), "store/* binary\r\n").unwrap(),
        |work| {
            std::fs::remove_file(work.join(".gitattributes")).unwrap();
            std::os::unix::fs::symlink("kumo.toml", work.join(".gitattributes")).unwrap();
        },
        |work| {
            let path = work.join(".gitattributes");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        },
    ];
    let w = World::new();
    for change in cases {
        edit_is_refused(&w, change, |err| {
            matches!(
                err,
                Error::InvalidAttributes {
                    from: Source::Remote
                }
            )
        });
    }
}

#[test]
fn the_attributes_are_checked_before_entries_and_store() {
    tampering_is_refused_before_the_key(
        |work| {
            std::fs::remove_file(work.join(".gitattributes")).unwrap();
            std::fs::remove_dir_all(work.join("entries")).unwrap();
            std::fs::write(work.join("entries"), "x\n").unwrap();
        },
        |err| matches!(err, Error::InvalidAttributes { .. }),
    );
}

#[test]
fn a_remote_with_more_entries_than_the_limit_is_refused_before_reading_them() {
    assert_eq!(MAX_ENTRIES, 1000);
    let w = World::new();
    let (entry, store) = (w.remote.write_blob(b"not toml"), w.remote.write_blob(b"x"));
    entries_are_refused(
        &w,
        |_| same_entries(1, 1000, &entry, &store),
        parsed_an_entry,
    );
    entries_are_refused(
        &w,
        |_| same_entries(1, 1001, &entry, &store),
        |err| {
            matches!(
                err,
                Error::TooManyEntries {
                    limit: MAX_ENTRIES,
                    from: Source::Remote
                }
            )
        },
    );
}

#[test]
fn a_remote_whose_trees_are_too_large_to_list_is_refused() {
    let w = World::new();
    let (entry, store) = (w.remote.write_blob(b"not toml"), w.remote.write_blob(b"x"));
    entries_are_refused(
        &w,
        |_| same_entries(1, 3000, &entry, &store),
        |err| layout_refused(err, "entries/ has too many items"),
    );
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let blob = remote.write_blob(b"x\n");
            for n in 0..200 {
                top.push(RawTreeItem::new("100644", &blob, &format!("extra-{n:04}")));
            }
        },
        |err| layout_refused(err, "the top level has too many items"),
    );
}

#[test]
fn a_remote_with_stores_larger_than_the_limit_is_refused_before_reading_them() {
    assert_eq!(MAX_STORE_BYTES, 16 * MAX_BLOB_BYTES);
    let w = World::new();
    let max_store_file = usize::try_from(MAX_BLOB_BYTES).unwrap();
    let entry = w.remote.write_blob(b"not toml");
    let full = w.remote.write_blob(&vec![0; max_store_file]);
    let byte = w.remote.write_blob(b"x");
    let over = w.remote.write_blob(&vec![0; max_store_file + 1]);
    entries_are_refused(&w, |_| same_entries(1, 16, &entry, &full), parsed_an_entry);
    entries_are_refused(
        &w,
        |_| {
            let mut added = same_entries(1, 16, &entry, &full);
            added.extend(same_entries(17, 1, &entry, &byte));
            added
        },
        |err| {
            matches!(
                err,
                Error::StoreTooLarge {
                    limit: MAX_STORE_BYTES,
                    from: Source::Remote
                }
            )
        },
    );
    entries_are_refused(
        &w,
        |_| same_entries(1, 1, &entry, &over),
        |err| layout_refused(err, "a store file is larger than 16 MiB"),
    );
}

#[test]
fn a_remote_with_an_entry_file_or_kumo_toml_larger_than_the_limit_is_refused() {
    let limit = usize::try_from(MAX_TEXT_BYTES).unwrap();
    assert_eq!(limit, 64 * 1024);
    let w = World::new();
    let store = w.remote.write_blob(b"x");
    let largest = w.remote.write_blob(&vec![b'#'; limit]);
    let over = w.remote.write_blob(&vec![b'#'; limit + 1]);
    entries_are_refused(
        &w,
        |_| same_entries(1, 1, &largest, &store),
        parsed_an_entry,
    );
    entries_are_refused(
        &w,
        |_| same_entries(1, 1, &over, &store),
        |err| layout_refused(err, "an entry file is larger than 64 KiB"),
    );
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let manifest = item_named(top, "kumo.toml");
            let text = remote.run_git(&["cat-file", "blob", &manifest.id]);
            let padding = "#".repeat(64 * 1024 + 1 - text.len() - 1);
            let blob = remote.write_blob(format!("{padding}\n{text}").as_bytes());
            put_item(top, RawTreeItem::new("100644", &blob, "kumo.toml"));
        },
        |err| layout_refused(err, "kumo.toml is larger than 64 KiB"),
    );
}

/// Whether `err` is a fetch that git refused for what `transfer.fsckObjects` checks.
fn fetch_refused(err: &Error) -> bool {
    matches!(err, Error::Git { command: "fetch", stderr, .. } if stderr.contains("fsck error"))
}

#[test]
fn a_tree_with_a_name_twice_or_a_file_that_is_a_folder_is_refused_at_the_fetch() {
    let w = World::new();
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let other = remote.write_blob(b"* filter=evil\n");
            top.push(RawTreeItem::new("100644", &other, ".gitattributes"));
        },
        fetch_refused,
    );
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let mut items = remote.tree_of("main:store");
            items.push(items[0].clone());
            let tree = remote.write_tree(&items);
            put_item(top, RawTreeItem::new("40000", &tree, "store"));
        },
        fetch_refused,
    );
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let lone = lone_tree(remote);
            put_item(top, RawTreeItem::new("100644", &lone, "kumo.toml"));
        },
        |err| {
            matches!(err, Error::Git { command: "fetch", stderr, .. }
                if stderr.contains("index-pack failed"))
        },
    );
}

#[test]
fn a_user_config_that_skips_the_checks_of_a_fetch_is_overridden() {
    let w = World::new();
    w.b.run_git(&["config", "fetch.fsckObjects", "false"]);
    w.b.run_git(&["config", "transfer.fsckObjects", "false"]);
    tree_tampering_is_refused(
        &w,
        |remote, top| {
            let other = remote.write_blob(b"* filter=evil\n");
            top.push(RawTreeItem::new("100644", &other, ".gitattributes"));
        },
        fetch_refused,
    );
}

/// A new tree object that no other tree lists, with one file. git sends a tree listed with the mode
/// of a file only when no item lists it as a tree.
fn lone_tree(remote: &Remote) -> String {
    let blob = remote.write_blob(b"lone\n");
    remote.write_tree(&[RawTreeItem::new("100644", &blob, "x")])
}

/// Makes `HEAD` of B a commit on it whose top level is that of `main` after `change`, which git
/// would refuse to fetch, by fetching it without the checks kumo's git makes; the remote keeps
/// its `main`.
fn commit_unchecked_on_b(w: &World, change: impl FnOnce(&Remote, &mut Vec<RawTreeItem>)) {
    let tip = w.remote.branch_tip("main");
    let commit = w.remote.commit_top(change);
    point_main_at(&w.b, &commit);
    w.remote.reset_branch(&tip);
}

#[test]
fn a_commit_of_this_mac_that_git_would_not_fetch_is_refused() {
    type Case = (fn(&Remote, &mut Vec<RawTreeItem>), fn(&Error) -> bool);
    let cases: [Case; 3] = [
        (
            |remote, top| {
                let other = remote.write_blob(b"* filter=evil\n");
                top.push(RawTreeItem::new("100644", &other, ".gitattributes"));
            },
            |err| {
                matches!(err, Error::InvalidRepoLayout { reason, from: Source::ThisMac }
                    if *reason == "a name appears twice in one folder")
            },
        ),
        (
            |remote, top| {
                let mut items = remote.tree_of("main:entries");
                items.push(items[0].clone());
                let tree = remote.write_tree(&items);
                put_item(top, RawTreeItem::new("40000", &tree, "entries"));
            },
            |err| {
                matches!(err, Error::InvalidRepoLayout { reason, .. }
                    if *reason == "a name appears twice in one folder")
            },
        ),
        (
            |remote, top| {
                let lone = lone_tree(remote);
                put_item(top, RawTreeItem::new("100644", &lone, "kumo.toml"));
            },
            |err| {
                matches!(
                    err,
                    Error::GitOutput {
                        command: "cat-file"
                    }
                )
            },
        ),
    ];
    let w = World::new();
    let head = w.b.git().head().unwrap().unwrap();
    for (change, expected) in cases {
        commit_unchecked_on_b(&w, change);
        let err = status(&w.b_ctx).unwrap_err();
        assert!(expected(&err), "{err}");
        point_main_at(&w.b, &head);
    }
}

#[test]
fn a_merge_that_fails_the_checks_is_undone_and_named_as_the_merge() {
    let w = World::new();
    w.remote.edit(|work| comment_manifest(work, "theirs"));
    comment_manifest(&w.b.repo(), "mine");
    w.b.run_git(&["commit", "--quiet", "-am", "Comment"]);
    // A merge driver of the user's that leaves a `kumo.toml` larger than kumo reads.
    let driver = w.b.home().join("grow.sh");
    std::fs::write(
        &driver,
        "#!/bin/sh\n{ head -c 70000 /dev/zero | tr '\\0' '#'; echo; cat \"$2\"; } > \"$1.new\" \
         && mv \"$1.new\" \"$1\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&driver, std::fs::Permissions::from_mode(0o755)).unwrap();
    let info = w.b.repo().join(".git/info");
    std::fs::create_dir(&info).unwrap();
    std::fs::write(info.join("attributes"), "kumo.toml merge=grow\n").unwrap();
    let command = format!("{} %A %B", driver.display());
    w.b.run_git(&["config", "merge.grow.driver", &command]);
    let check = expect_unchanged(&w.b, &w.remote);

    let err = try_sync(&w.b_ctx, pass_and_confirm()).unwrap_err();
    assert!(
        matches!(&err, Error::InvalidRepoLayout { reason, from: Source::Merge }
            if *reason == "kumo.toml is larger than 64 KiB"),
        "{err}"
    );
    check();
}

#[test]
fn a_merge_with_more_entries_than_the_limit_is_refused_before_anything_changes() {
    let w = World::new();
    let base = w.remote.branch_tip("main");
    let entry = w.remote.write_blob(b"not toml");
    let store = w.remote.write_blob(b"x");
    w.remote.commit_top(|remote, top| {
        set_entries(
            remote,
            top,
            Some("main"),
            &same_entries(1, 600, &entry, &store),
        );
    });
    w.b.run_git(&["fetch", "--quiet", "origin"]);
    w.b.run_git(&["reset", "--quiet", "--hard", "origin/main"]);
    let mut top = w.remote.tree_of(base.as_str());
    let added = same_entries(601, 600, &entry, &store);
    set_entries(&w.remote, &mut top, Some(base.as_str()), &added);
    let tree = w.remote.write_tree(&top);
    w.remote.commit_tree_on(&[&base], &tree);

    let check = expect_unchanged(&w.b, &w.remote);
    let err = try_sync(&w.b_ctx, []).unwrap_err();
    assert!(
        matches!(
            err,
            Error::TooManyEntries {
                limit: MAX_ENTRIES,
                from: Source::Change
            }
        ),
        "{err}"
    );
    check();
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

#[test]
fn a_merge_base_is_not_held_to_the_top_level_the_attributes_and_the_limits() {
    let w = World::new();
    let readme = w.remote.write_blob(b"old\n");
    let tampered = w.remote.commit_top(|remote, top| {
        top.retain(|item| item.name != ".gitattributes");
        top.push(RawTreeItem::new("100644", &readme, "README"));
        let max_store_file = usize::try_from(MAX_BLOB_BYTES).unwrap();
        let large = remote.write_blob(&vec![0; max_store_file + 1]);
        let added = same_entries(1, 1, &remote.write_blob(b"not toml"), &large);
        set_entries(remote, top, Some("main"), &added);
    });
    let large = ["entries/000000000001.toml", "store/000000000001"];
    w.b.run_git(&["fetch", "--quiet", "origin"]);
    w.b.run_git(&["reset", "--quiet", "--hard", "origin/main"]);
    w.b.run_git(&["rm", "--quiet", "README", large[0], large[1]]);
    std::fs::write(w.b.repo().join(".gitattributes"), ATTRIBUTES_CONTENTS).unwrap();
    w.b.run_git(&["add", ".gitattributes"]);
    w.b.run_git(&["commit", "--quiet", "-m", "Undo"]);
    w.remote.edit(|work| {
        for path in ["README", large[0], large[1]] {
            std::fs::remove_file(work.join(path)).unwrap();
        }
        std::fs::write(work.join(".gitattributes"), ATTRIBUTES_CONTENTS).unwrap();
        comment_manifest(work, "theirs");
    });
    assert_eq!(
        w.b.run_git(&["merge-base", "HEAD", "origin/main"])
            .trim_end(),
        tampered.as_str(),
        "the fetch of the sync finds the same merge base"
    );

    sync_confirming(&w.b_ctx);
    assert_no_merge(&w.b);
    w.b.assert_clean();
    assert!(!w.b.repo().join("README").exists());
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );
}

#[test]
fn a_send_whose_store_would_be_too_large_is_refused_before_the_confirmation() {
    let w = World::new();
    w.a.write_home(".env", b"A=1\n", 0o600);
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![NewFile {
            path: home_path(".env"),
            encryption: dotenv_values(&["A"]),
        }],
    };
    let mut prompts = ScriptedPrompts::new([pass()]);
    apply(&w.a_ctx, &mut Session::default(), &mut prompts, &changes)
        .unwrap()
        .unwrap();
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.b.write_home(".env", &many_assignments(), 0o600);
    let check = expect_unchanged(&w.b, &w.remote);
    let err = try_sync(&w.b_ctx, [pass()]).unwrap_err();
    assert!(
        matches!(&err, Error::EncodedTooLarge { path, limit: MAX_BLOB_BYTES } if path == "~/.env"),
        "{err}"
    );
    check();
}

#[test]
fn a_merge_base_with_an_entry_without_a_store_is_refused() {
    let w = World::new();
    let lone = "entries/000000000001.toml";
    let tampered = w.remote.commit_top(|remote, top| {
        let mut items = remote.tree_of("main:entries");
        items.push(RawTreeItem::new(
            "100644",
            &remote.write_blob(b"not toml"),
            "000000000001.toml",
        ));
        let tree = remote.write_tree(&items);
        put_item(top, RawTreeItem::new("40000", &tree, "entries"));
    });
    w.b.run_git(&["fetch", "--quiet", "origin"]);
    w.b.run_git(&["reset", "--quiet", "--hard", "origin/main"]);
    w.b.run_git(&["rm", "--quiet", lone]);
    w.b.run_git(&["commit", "--quiet", "-m", "Undo"]);
    w.remote.edit(|work| {
        std::fs::remove_file(work.join(lone)).unwrap();
        comment_manifest(work, "theirs");
    });
    let merge_base = w.b.run_git(&["merge-base", "HEAD", "origin/main"]);
    assert_eq!(merge_base.trim_end(), tampered.as_str());

    let check = expect_unchanged(&w.b, &w.remote);
    let err = try_sync(&w.b_ctx, []).unwrap_err();
    assert!(
        matches!(&err, Error::InvalidRepoLayout { reason, from: Source::MergeBase }
            if *reason == "entries/ and store/ do not name the same ids"),
        "{err}"
    );
    check();
}

#[test]
fn a_file_committed_beside_the_data_on_this_mac_is_refused_everywhere() {
    let w = World::new();
    w.b.write("README", b"mine\n");
    w.b.run_git(&["add", "README"]);
    w.b.run_git(&["commit", "--quiet", "-m", "Readme"]);
    w.b.write_home(".bashrc", b"b\n", 0o600);
    let check = expect_unchanged(&w.b, &w.remote);
    let refused = |result: kumo::Result<()>| {
        let err = result.unwrap_err();
        assert!(
            matches!(
                &err,
                Error::UnexpectedTopLevel { name, from: Source::ThisMac } if name == "README"
            ),
            "{err}"
        );
    };
    refused(status(&w.b_ctx).map(drop));
    refused(list_files(&w.b_ctx, &[]).map(drop));
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![NewFile {
            path: home_path(".bashrc"),
            encryption: Encryption::File,
        }],
    };
    let mut prompts = ScriptedPrompts::new([]);
    refused(apply(&w.b_ctx, &mut Session::default(), &mut prompts, &changes).map(drop));
    refused(try_sync(&w.b_ctx, []).map(drop));
    check();
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

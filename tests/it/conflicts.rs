use std::path::{Path, PathBuf};

use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::git::CommitId;
use kumo::sync::SyncOutcome;

use crate::support::{
    Answer, Machine, World, expect_unchanged, home_path, new_pass, pass, pass_and_confirm, started,
    sync_confirming, sync_plan, try_sync,
};

fn local_conflict(rel: &str) -> SyncOutcome {
    SyncOutcome::LocalConflicts(vec![home_path(rel)])
}

#[test]
fn changes_on_both_sides_stop_before_anything_changes() {
    let w = World::new();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"from b\n", 0o600);
    let check = expect_unchanged(&w.b, &w.remote);

    assert_eq!(
        try_sync(&w.b_ctx, [pass()]).unwrap(),
        local_conflict(".zshrc")
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"from b\n");
    check();
}

#[test]
fn one_conflict_stops_the_other_entries_too() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", b"a 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    w.a.write_home(".a", b"a 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"from b\n", 0o600);
    let check = expect_unchanged(&w.b, &w.remote);

    assert_eq!(
        try_sync(&w.b_ctx, [pass()]).unwrap(),
        local_conflict(".zshrc")
    );
    assert_eq!(w.b.read_home(".a").unwrap(), b"a 1\n");
    check();
}

#[test]
fn entries_committed_differently_on_both_sides_conflict() {
    let w = World::new();
    w.b.write_home(".zshrc", b"from b\n", 0o600);
    w.remote.reject_pushes();
    assert!(matches!(
        try_sync(&w.b_ctx, pass_and_confirm()),
        Err(Error::Git {
            command: "push",
            ..
        })
    ));
    w.remote.accept_pushes();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    let check = expect_unchanged(&w.b, &w.remote);

    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), local_conflict(".zshrc"));
    check();
}

#[test]
fn an_entry_removed_here_and_changed_there_conflicts_under_its_remote_path() {
    let w = World::new();
    let id = w.zshrc;
    w.b.run_git(&[
        "rm",
        "--quiet",
        &format!("entries/{id}.toml"),
        &format!("store/{id}"),
    ]);
    w.b.run_git(&["commit", "--quiet", "-m", "Remove"]);
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    let check = expect_unchanged(&w.b, &w.remote);

    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), local_conflict(".zshrc"));
    check();
}

#[test]
fn a_different_file_on_the_first_sync_is_a_conflict() {
    let (remote, a, a_ctx) = started();
    a.add(&a_ctx, ".zshrc", b"from a\n", 0o600, new_pass());
    sync_confirming(&a_ctx);
    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    b.write_home(".zshrc", b"from b\n", 0o600);
    let check = expect_unchanged(&b, &remote);

    assert_eq!(
        try_sync(&b_ctx, [pass()]).unwrap(),
        local_conflict(".zshrc")
    );
    assert_eq!(b.read_home(".zshrc").unwrap(), b"from b\n");
    check();
}

#[test]
fn a_recorded_hash_for_another_path_is_not_used() {
    let w = World::new();
    let mut state = w.b.state();
    state.record(w.zshrc, &home_path(".moved"), ContentHash::of(b"zsh 1\n"));
    state.save(&w.b_ctx.paths().state).unwrap();
    w.a.write_home(".zshrc", b"from a\n", 0o600);
    sync_confirming(&w.a_ctx);
    let check = expect_unchanged(&w.b, &w.remote);

    assert_eq!(
        try_sync(&w.b_ctx, [pass()]).unwrap(),
        local_conflict(".zshrc")
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    check();
}

#[test]
fn a_missing_base_commit_does_not_lose_the_recorded_hashes() {
    let w = World::new();
    let mut state = w.b.state();
    state.base_commit = Some("0".repeat(40).parse::<CommitId>().unwrap());
    state.save(&w.b_ctx.paths().state).unwrap();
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
    let plan = sync_plan(&w.b_ctx, [Answer::Confirm(true)]);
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
fn a_git_merge_conflict_is_aborted_and_keeps_the_local_commit() {
    let w = World::new();
    // Both sides add `README` with different contents: an add/add conflict.
    w.remote
        .edit(|work| std::fs::write(work.join("README"), "theirs\n").unwrap());
    w.b.write("README", b"mine\n");
    w.b.run_git(&["add", "README"]);
    w.b.run_git(&["commit", "--quiet", "-m", "Readme"]);
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.b.mark_last_sync();
    let tip = w.remote.branch_tip("main");
    // The `Update` commit is made on the `Readme` commit, not on the base, so the base stays.
    let base = w.b.state().base_commit;

    for _ in 0..2 {
        let outcome = try_sync(&w.b_ctx, pass_and_confirm()).unwrap();
        assert_eq!(outcome, SyncOutcome::MergeConflict);
        assert_eq!(w.b.last_subject(), "Update ~/.zshrc");
        assert_eq!(w.b.git().operation_in_progress().unwrap(), None);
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
    let w = World::new();
    w.remote.edit(change);
    let check = expect_unchanged(&w.b, &w.remote);
    let err = try_sync(&w.b_ctx, answers).unwrap_err();
    assert!(expected(&err), "{err}");
    check();
    assert_eq!(w.b.read_home(".evil"), None);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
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

#[test]
fn a_sealed_key_removed_on_the_remote_is_refused() {
    tampering_is_refused_before_the_key(
        |work| std::fs::write(work.join("kumo.toml"), "format = 1\n").unwrap(),
        |err| matches!(err, Error::InvalidManifest(_)),
    );
}

#[test]
fn an_entry_without_a_store_is_refused() {
    tampering_is_refused_before_the_key(
        |work| std::fs::remove_file(only_file(work, "store")).unwrap(),
        |err| matches!(err, Error::InvalidRepoLayout(_)),
    );
}

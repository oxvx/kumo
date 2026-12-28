use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::data::entry::{Encryption, EntryId};
use kumo::sync::{Choice, ConflictKind, Merged, SyncOutcome};

use crate::support::{
    Answer, FOLDER, World, commits, convert_to, dotenv_values, expect_unchanged, home_path, pass,
    pass_and_confirm, resolving, sync_confirming, sync_counting, sync_plan, track, try_sync,
    try_sync_failing,
};

/// The lines both machines start from.
const BASE: &[u8] = b"1\n2\n3\n4\n5\n";

/// `rel` merged as a conflict of `kind`.
fn merged_file(rel: &str, kind: ConflictKind) -> Merged {
    Merged {
        path: home_path(rel),
        kind,
    }
}

/// `~/.zshrc` merged as a conflict of `kind`.
fn merged(kind: ConflictKind) -> [Merged; 1] {
    [merged_file(".zshrc", kind)]
}

/// Both machines synced with [`BASE`] in `~/.zshrc`.
fn synced_lines() -> World {
    let w = World::new();
    w.a.write_home(".zshrc", BASE, 0o640);
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w
}

/// Both machines synced with [`BASE`] in `~/.a` and in `~/.zshrc`.
fn synced_two_files() -> World {
    let w = World::new();
    w.a.add(&w.a_ctx, ".a", BASE, 0o640, pass());
    w.a.write_home(".zshrc", BASE, 0o640);
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w
}

/// The copy of B's `~/.zshrc` in the backup folder of the sync after [`synced_lines`], which made
/// the first folder.
fn backed_up_after_synced_lines(w: &World) -> Vec<u8> {
    assert_eq!(w.b.backup_folders(), [FOLDER, &format!("{FOLDER}-2")]);
    w.b.read_backup(&format!("{FOLDER}-2"), ".zshrc")
}

/// B committed `on_b` in `~/.zshrc` but could not push it; A then sent `on_a`.
fn committed_on_both(on_b: &[u8], on_a: &[u8]) -> World {
    let w = synced_lines();
    w.commit_unpushed_on_b(".zshrc", on_b, 0o640);
    w.a.write_home(".zshrc", on_a, 0o640);
    sync_confirming(&w.a_ctx);
    w
}

/// B committed a change to the last line of `~/.zshrc` but could not push it; A then sent a change
/// to the first line.
fn committed_apart() -> World {
    committed_on_both(b"1\n2\n3\n4\nE\n", b"A\n2\n3\n4\n5\n")
}

/// Both machines synced with `~/.env`, whose `TOKEN` is encrypted, as `TOKEN=one`, `PORT=1`,
/// `HOST=a` and `MODE=x`.
fn synced_dotenv() -> (World, EntryId) {
    let w = World::new();
    let base: &[u8] = b"TOKEN=one\nPORT=1\nHOST=a\nMODE=x\n";
    let [env] = track(
        &w.a,
        &w.a_ctx,
        &[(".env", base, dotenv_values(&["TOKEN"]))],
        pass(),
    )[..] else {
        panic!("one entry")
    };
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    (w, env)
}

/// A sends `TOKEN=two` in `~/.env`.
fn send_token_two(w: &World) {
    w.a.write_home(".env", b"TOKEN=two\nPORT=1\nHOST=a\nMODE=x\n", 0o600);
    sync_confirming(&w.a_ctx);
}

/// [`synced_dotenv`], then A sent `TOKEN=two`.
fn dotenv_sent_from_a() -> (World, EntryId) {
    let (w, env) = synced_dotenv();
    send_token_two(&w);
    (w, env)
}

#[test]
fn a_home_conflict_after_a_fast_forward_merges_against_the_base_commit() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.run_git(&["fetch", "--quiet"]);
    w.b.run_git(&["merge", "--quiet", "--ff-only", "origin/main"]);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    // The merge base is the remote commit now; only the base commit holds the synced lines.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(1, 0), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn a_home_edit_that_conflicts_with_the_merge_of_the_commits_is_asked_about() {
    let w = committed_apart();
    w.b.write_home(".zshrc", b"B\n2\n3\n4\nE\n", 0o640);
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\n3\n4\n5\n");
}

#[test]
fn a_home_conflict_whose_synced_entry_differs_from_the_predicted_one_is_asked_about() {
    let w = synced_lines();
    convert_to(&w.a_ctx, w.zshrc, &Encryption::None);
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\n3\n4\n5\n");
}

#[test]
fn a_base_commit_without_the_recorded_content_falls_back_to_the_merge_base() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.run_git(&["fetch", "--quiet"]);
    w.b.run_git(&["merge", "--quiet", "--ff-only", "origin/main"]);
    w.b.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    let mut state = w.b.state();
    let recorded = ContentHash::of(b"A\n2\n3\n4\n5\n");
    state.record(w.zshrc, &home_path(".zshrc"), recorded);
    state.save(&w.b_ctx.paths().state).unwrap();
    w.a.write_home(".zshrc", b"A\nC\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"A\n2\n3\n4\nE\n", 0o640);
    // The base commit holds `BASE`; the merge base holds the recorded lines.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\nC\n3\n4\nE\n");
}

#[test]
fn entries_committed_apart_with_other_encryptions_are_asked_about() {
    let (w, env) = synced_dotenv();
    convert_to(&w.b_ctx, env, &dotenv_values(&["TOKEN", "PORT"]));
    send_token_two(&w);
    w.b.write_home(".env", b"TOKEN=one\nPORT=1\nHOST=a\nMODE=y\n", 0o600);
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(
        w.b.read_home(".env").unwrap(),
        b"TOKEN=two\nPORT=1\nHOST=a\nMODE=x\n"
    );
}

#[test]
fn a_repository_merge_the_entry_cannot_encode_is_asked_about() {
    let (w, _) = synced_dotenv();
    w.commit_unpushed_on_b(".env", b"TOKEN=one\nPORT=1\nHOST=a\nMODE=y\n", 0o600);
    send_token_two(&w);
    w.b.write_home(
        ".env",
        b"TOKEN=one\nPORT=1\nnot an assignment\nMODE=y\n",
        0o600,
    );
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(
        w.b.read_home(".env").unwrap(),
        b"TOKEN=two\nPORT=1\nHOST=a\nMODE=x\n"
    );
}

#[test]
fn a_home_merge_back_to_the_merge_base_reaches_the_remote() {
    let w = synced_lines();
    w.commit_unpushed_on_b(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", BASE, 0o640);
    // The commit of b, the commit that sends the merge, and the merge commit.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    sync_confirming(&w.a_ctx);
    w.agree(BASE);
}

#[test]
fn a_repository_merge_back_to_the_merge_base_reaches_the_remote() {
    let w = committed_on_both(b"A\n2\n3\n4\nE\n", b"1\n2\n3\n4\nE\n");
    w.b.write_home(".zshrc", BASE, 0o640);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    sync_confirming(&w.a_ctx);
    w.agree(BASE);
}

#[test]
fn a_home_file_and_the_remote_changed_apart_are_merged_without_a_question() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    // The commit that sends the merge, and the merge commit.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    assert!(plan.send.is_empty() && plan.receive.is_empty() && plan.resolved.is_empty());
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\n3\n4\nE\n");
    assert_eq!(backed_up_after_synced_lines(&w), b"1\n2\n3\n4\nE\n");
    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.receive, [home_path(".zshrc")]);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn every_conflict_changed_apart_is_merged_in_one_sync() {
    let w = synced_two_files();
    for rel in [".a", ".zshrc"] {
        w.a.write_home(rel, b"A\n2\n3\n4\n5\n", 0o640);
        w.b.write_home(rel, b"1\n2\n3\n4\nE\n", 0o640);
    }
    sync_confirming(&w.a_ctx);
    // One commit that sends both merges, and the merge commit.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(
        plan.merged,
        [
            merged_file(".a", ConflictKind::Home),
            merged_file(".zshrc", ConflictKind::Home)
        ]
    );
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
    for m in [&w.a, &w.b] {
        assert_eq!(m.read_home(".a").unwrap(), b"A\n2\n3\n4\nE\n");
    }
}

#[test]
fn cancelling_a_question_after_a_merge_changes_nothing() {
    let w = synced_two_files();
    w.a.write_home(".a", b"A\n2\n3\n4\n5\n", 0o640);
    w.a.write_home(".zshrc", b"1\n2\nC\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".a", b"1\n2\n3\n4\nE\n", 0o640);
    w.b.write_home(".zshrc", b"1\n2\n3\nD\n5\n", 0o640);
    let check = expect_unchanged(&w.b, &w.remote);
    let answers = [pass(), Answer::Choose(".zshrc", None)];
    assert_eq!(try_sync(&w.b_ctx, answers).unwrap(), SyncOutcome::Cancelled);
    assert_eq!(w.b.read_home(".a").unwrap(), b"1\n2\n3\n4\nE\n");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"1\n2\n3\nD\n5\n");
    assert_eq!(
        w.b.backup_folders(),
        [FOLDER],
        "only the folder of the first sync"
    );
    check();
}

#[test]
fn a_home_file_edited_after_its_commit_is_merged_with_that_edit() {
    let w = committed_apart();
    w.b.write_home(".zshrc", b"1\n2\nX\n4\nE\n", 0o640);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\nX\n4\nE\n");
}

#[test]
fn a_line_changed_back_after_its_commit_stays_changed_back() {
    let w = committed_on_both(b"1\nB\n3\n4\n5\n", b"1\nB\n3\n4\nE\n");
    w.b.write_home(".zshrc", BASE, 0o640);
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    sync_confirming(&w.a_ctx);
    w.agree(b"1\n2\n3\n4\nE\n");
}

#[test]
fn a_missing_home_file_takes_the_merge_of_the_commits() {
    let w = committed_apart();
    std::fs::remove_file(w.b.env.home.join(".zshrc")).unwrap();
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn a_merge_that_is_the_remote_commit_keeps_it_and_sends_nothing() {
    let w = committed_on_both(b"1\n2\n3\n4\nE\n", b"A\n2\n3\n4\nE\n");
    // The commit of b and the merge commit.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn a_merge_that_is_this_machines_commit_keeps_it_and_sends_nothing_more() {
    let w = committed_on_both(b"A\n2\n3\n4\nE\n", b"A\n2\n3\n4\n5\n");
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(2, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    assert_eq!(
        w.b.backup_folders(),
        [FOLDER],
        "the home file has the merge"
    );
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn a_home_conflict_without_the_recorded_content_in_a_store_is_asked_about() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    let mut state = w.b.state();
    state.record(w.zshrc, &home_path(".zshrc"), ContentHash::of(b"9\n"));
    state.save(&w.b_ctx.paths().state).unwrap();
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
}

#[test]
fn a_missing_base_commit_merges_against_the_merge_base() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    let mut state = w.b.state();
    state.base_commit = Some("0".repeat(40).parse().unwrap());
    state.save(&w.b_ctx.paths().state).unwrap();
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn a_home_merge_that_is_heads_content_but_not_the_remotes_is_asked_about() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\nE\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.run_git(&["fetch", "--quiet"]);
    w.b.run_git(&["merge", "--quiet", "--ff-only", "origin/main"]);
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\n3\n4\n5\n");
}

#[test]
fn entries_committed_apart_are_merged_without_a_question() {
    let w = committed_apart();
    // The commit of b, the commit that sends the merge, and the merge commit.
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(3, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Repository));
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\n3\n4\nE\n");
    assert_eq!(backed_up_after_synced_lines(&w), b"1\n2\n3\n4\nE\n");
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nE\n");
}

#[test]
fn changes_to_next_lines_are_still_asked_about() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"1\n2\nC\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\nD\n5\n", 0o640);
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"1\n2\nC\n4\n5\n");
}

#[test]
fn a_merge_of_a_file_with_encrypted_values_is_encrypted_again() {
    let (w, env) = dotenv_sent_from_a();
    w.b.write_home(".env", b"TOKEN=one\nPORT=1\nHOST=a\nMODE=y\n", 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.merged, [merged_file(".env", ConflictKind::Home)]);
    let both = b"TOKEN=two\nPORT=1\nHOST=a\nMODE=y\n";
    assert_eq!(w.b.read_home(".env").unwrap(), both);
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.read_home(".env").unwrap(), both);
    assert_eq!(w.a.recorded_hash(env), ContentHash::of(both));
}

#[test]
fn a_home_merge_the_entry_cannot_encode_is_asked_about() {
    let (w, _) = dotenv_sent_from_a();
    w.b.write_home(
        ".env",
        b"TOKEN=one\nPORT=1\nHOST=a\nnot an assignment\n",
        0o600,
    );
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(
        w.b.read_home(".env").unwrap(),
        b"TOKEN=two\nPORT=1\nHOST=a\nMODE=x\n"
    );
}

#[test]
fn a_merge_not_written_home_is_not_merged_again_over_the_home_file() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let home = w.b.env.home.join(".zshrc");
    let edit = Box::new(move || std::fs::write(home, b"1\n2\n3\n4\nF\n").unwrap());
    let failure = try_sync_failing(&w.b_ctx, [pass(), Answer::ConfirmAfter(edit, true)])
        .expect_err("the home file changed before the merge was written");
    assert!(
        matches!(failure.error, Error::HomeFileChanged { .. }),
        "{failure:?}"
    );
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"1\n2\n3\n4\nF\n");

    w.a.write_home(".zshrc", b"A\n2\nC\n4\n5\n", 0o640);
    sync_confirming(&w.a_ctx);
    // B's commit has A's first line and B's home file does not, so merging that file against the
    // commit would remove the line.
    let plan = sync_plan(&w.b_ctx, resolving(".zshrc", Choice::Theirs));
    assert_eq!(plan.merged, []);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"A\n2\nC\n4\n5\n");
}

#[test]
fn a_merge_kept_as_the_remote_version_but_not_written_home_keeps_the_remote_edit() {
    let w = committed_on_both(b"1\n2\n3\n4\nE\n", b"A\n2\n3\n4\nE\n");
    let home = w.b.env.home.join(".zshrc");
    let edit = Box::new(move || std::fs::write(home, b"1\n2\n3\n4\nF\n").unwrap());
    let failure = try_sync_failing(&w.b_ctx, [pass(), Answer::ConfirmAfter(edit, true)])
        .expect_err("the home file changed before the merge was written");
    assert!(
        matches!(failure.error, Error::HomeFileChanged { .. }),
        "{failure:?}"
    );
    // The hash recorded is that of the home file as judged, so B's new edit merges with A's
    // first line instead of being sent over it.
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    sync_confirming(&w.a_ctx);
    w.agree(b"A\n2\n3\n4\nF\n");
}

#[test]
fn a_merge_that_gives_the_remote_version_writes_it_without_sending() {
    let w = synced_lines();
    w.a.write_home(".zshrc", b"A\n2\n3\n4\nE\n", 0o640);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"1\n2\n3\n4\nE\n", 0o640);
    let check = expect_unchanged(&w.b, &w.remote);
    let answers = [pass(), Answer::Confirm(false)];
    assert_eq!(
        try_sync(&w.b_ctx, answers).unwrap(),
        SyncOutcome::Cancelled,
        "a merge is confirmed"
    );
    check();
    let plan = sync_counting(&w.b, &w.b_ctx, &w.remote, commits(0, 1), pass_and_confirm());
    assert_eq!(plan.merged, merged(ConflictKind::Home));
    w.agree(b"A\n2\n3\n4\nE\n");
}

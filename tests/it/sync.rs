use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::data::entry::{Encryption, EntryId};
use kumo::git::Divergence;
use kumo::ops::files::{Changes, NewFile, apply};
use kumo::sync::{Choice, Conflict, ConflictKind, Ctx, Session, SyncOutcome, SyncPlan, status};

use crate::support::{
    Answer, Machine, Remote, ScriptedPrompts, World, dotenv_values, expect_unchanged, home_path,
    new_pass, pass, resolving, started, sync_confirming, sync_plan, try_sync,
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
    let plan = sync_confirming(&ctx);
    assert!(plan.send.is_empty() && plan.receive.is_empty() && plan.forget.is_empty());
    assert_eq!(
        plan.divergence,
        Some(Divergence {
            ahead: 1,
            behind: 0
        })
    );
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
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".zshrc")]);
    assert_eq!(
        plan.divergence,
        Some(Divergence {
            ahead: 0,
            behind: 0
        })
    );
    assert_eq!(w.b.last_subject(), "Update ~/.zshrc");
    assert_eq!(
        w.remote.branch_tip("main"),
        w.b.git().head().unwrap().unwrap()
    );

    let plan = sync_confirming(&w.a_ctx);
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
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.receive, [home_path(".a")]);
    assert_eq!(
        plan.divergence,
        Some(Divergence {
            ahead: 1,
            behind: 1
        })
    );
    assert_eq!(w.b.last_subject(), "Merge origin/main");
    assert_eq!(w.b.read_home(".a").unwrap(), b"a\n");
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.read_home(".b").unwrap(), b"b\n");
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
    let check = expect_unchanged(&a, &remote);
    assert!(matches!(
        try_sync(&a_ctx, []),
        Err(Error::SealedKeyConflict)
    ));
    check();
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
        divergence: Some(Divergence {
            ahead: 0,
            behind: 0,
        }),
        ..SyncPlan::default()
    };
    assert_eq!(sync_plan(&b_ctx, [pass()]), in_step);
    assert_eq!(b.home_mode(".zshrc"), 0o600, "the file is not rewritten");
    let state = b.state();
    assert_eq!(state.recorded.len(), 1);
    assert_eq!(state.recorded[&id].hash, ContentHash::of(b"z\n"));
    assert_eq!(state.base_commit, b.git().head().unwrap());
    assert_eq!(try_sync(&b_ctx, []).unwrap(), SyncOutcome::UpToDate);
}

#[test]
fn a_remote_without_entries_needs_no_passphrase() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run(&remote);
    assert_eq!(try_sync(&ctx, []).unwrap(), SyncOutcome::UpToDate);
}

const ENV: &[u8] = b"API_TOKEN=s3cr3t\nDB_PASSWORD=\"p w\"\nPORT=8080\n";

/// Writes each `(rel, content, encryption)` to the home directory of `m` and adds them in one
/// commit with `answer`; returns their ids in the same order.
fn track(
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

/// `~/.env` with an unclosed quote on the secret `API_TOKEN`.
const BROKEN: &[u8] = b"API_TOKEN=\"s3cr3t\nPORT=1\n";

/// A [`World`] where A added `~/.env` with values encryption of `API_TOKEN`, and both machines
/// synced it.
fn values_on_both() -> (World, EntryId) {
    let w = World::new();
    let to = dotenv_values(&["API_TOKEN"]);
    let id = track(&w.a, &w.a_ctx, &[(".env", ENV, to)], pass())[0];
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    assert_eq!(w.b.read_home(".env").unwrap(), ENV);
    (w, id)
}

/// Checks that `err` refuses `~/.env` for its unclosed quote, without its secret value.
fn assert_cannot_encode_env(err: &Error) {
    assert!(
        matches!(
            err,
            Error::CannotEncode { path, source }
                if path == "~/.env" && matches!(**source, Error::UnclosedQuote { line: 1, .. })
        ),
        "{err:?}"
    );
    assert_eq!(err.to_string(), "cannot encrypt the values of '~/.env'");
    assert!(!format!("{err:?}").contains("s3cr3t"), "{err:?}");
}

#[test]
fn a_values_file_edited_so_it_cannot_be_encoded_stops_the_sync_before_the_confirmation() {
    let (w, _id) = values_on_both();
    w.b.write_home(".env", BROKEN, 0o600);
    let unchanged = expect_unchanged(&w.b, &w.remote);

    let err = try_sync(&w.b_ctx, [pass()]).unwrap_err();
    assert_cannot_encode_env(&err);
    unchanged();
    assert_eq!(w.b.read_home(".env").unwrap(), BROKEN);
}

#[test]
fn a_values_file_that_cannot_be_encoded_can_only_lose_its_conflict() {
    const EDITED: &[u8] = b"API_TOKEN=n3w\nDB_PASSWORD=\"p w\"\nPORT=8080\n";
    let (w, id) = values_on_both();
    w.a.write_home(".env", EDITED, 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".env", BROKEN, 0o600);
    let unchanged = expect_unchanged(&w.b, &w.remote);

    let inspect = Box::new(|conflict: &Conflict| {
        assert_eq!(conflict.kind, ConflictKind::Home);
        assert_eq!(conflict.mine.as_ref().unwrap().bytes, BROKEN);
        assert_eq!(conflict.theirs.as_ref().unwrap().bytes, EDITED);
    });
    let err = try_sync(
        &w.b_ctx,
        [pass(), Answer::Inspect(inspect, Some(Choice::Mine))],
    )
    .unwrap_err();
    assert_cannot_encode_env(&err);
    unchanged();
    assert_eq!(w.b.read_home(".env").unwrap(), BROKEN);
    assert_eq!(w.b.read_home(".env.kumo-mine"), None);

    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert!(plan.send.is_empty(), "{plan:?}");
    assert_eq!(plan.receive, [home_path(".env")]);
    assert_eq!(plan.resolved.len(), 1, "{plan:?}");
    assert_eq!(plan.resolved[0].kind, ConflictKind::Home);
    assert_eq!(plan.resolved[0].backup, Some(home_path(".env.kumo-mine")));
    assert_eq!(w.b.read_home(".env").unwrap(), EDITED);
    assert_eq!(w.b.read_home(".env.kumo-mine").unwrap(), BROKEN);
    assert_eq!(w.b.recorded_hash(id), ContentHash::of(EDITED));
    assert_eq!(w.b.git().head().unwrap(), Some(w.remote.branch_tip("main")));
    w.b.assert_clean();
}

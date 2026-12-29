use kumo::Error;
use kumo::data::entry::{Encryption, EntryId};
use kumo::ops::files::{Changes, apply};
use kumo::sync::safety::SecretWarning;
use kumo::sync::{Choice, Ctx, Exposed, Session, SyncOutcome, SyncPlan, Weakened};

use crate::support::{
    Answer, ScriptedPrompts, World, convert_to, dotenv_values, expect_unchanged, home_path, pass,
    push_change, resolving, sync_confirming, sync_plan, track, try_sync,
};

const ENV: &[u8] = b"API_TOKEN=s3cr3t\nDB_PASSWORD=\"p w\"\nPORT=8080\n";

/// Stops tracking entry `id` and commits it.
fn untrack(ctx: &Ctx, id: EntryId) {
    let changes = Changes {
        untrack: vec![id],
        add: Vec::new(),
    };
    apply(
        ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new([]),
        &changes,
    )
    .unwrap()
    .unwrap();
}

fn weakened(rel: &str, before: Encryption, after: Encryption) -> Weakened {
    Weakened {
        path: home_path(rel),
        before,
        after,
    }
}

fn exposed(rel: &str, names: &[&str], private_key: bool) -> Exposed {
    Exposed {
        path: home_path(rel),
        warning: SecretWarning {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            private_key,
            ..SecretWarning::default()
        },
    }
}

/// A [`World`] where A added `~/.env` with `encryption` and both machines synced it.
fn env_on_both(encryption: Encryption) -> (World, EntryId) {
    let w = World::new();
    let id = track(&w.a, &w.a_ctx, &[(".env", ENV, encryption)], pass())[0];
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    (w, id)
}

#[test]
fn an_entry_the_remote_turns_back_to_an_older_pair_without_encryption_is_weakened() {
    let (w, id) = env_on_both(Encryption::None);
    let without = w.remote.branch_tip("main");
    convert_to(&w.a_ctx, id, &Encryption::File);
    sync_confirming(&w.a_ctx);
    let plan = sync_confirming(&w.b_ctx);
    assert!(plan.weakened.is_empty(), "{plan:?}");

    push_change(w.remote.url(), |work| {
        for path in [format!("entries/{id}.toml"), format!("store/{id}")] {
            std::fs::write(work.join(&path), w.remote.show(&without, &path)).unwrap();
        }
    });

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(
        plan.weakened,
        [weakened(".env", Encryption::File, Encryption::None)]
    );
    assert!(plan.receive.is_empty(), "same content: {plan:?}");
    assert!(plan.exposed.is_empty(), "nothing is sent: {plan:?}");
}

#[test]
fn another_entry_at_the_same_path_without_encryption_is_weakened() {
    let w = World::new();
    untrack(&w.a_ctx, w.zshrc);
    let readded = track(
        &w.a,
        &w.a_ctx,
        &[(".zshrc", b"zsh 1\n", Encryption::None)],
        pass(),
    )[0];
    assert_ne!(readded, w.zshrc);
    sync_confirming(&w.a_ctx);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(
        plan.weakened,
        [weakened(".zshrc", Encryption::File, Encryption::None)]
    );
}

#[test]
fn values_encryption_is_weakened_only_when_it_drops_a_value() {
    let both = dotenv_values(&["API_TOKEN", "DB_PASSWORD"]);
    let one = dotenv_values(&["API_TOKEN"]);
    let (w, id) = env_on_both(both.clone());
    let synced_after = |to: &Encryption| -> SyncPlan {
        convert_to(&w.a_ctx, id, to);
        sync_confirming(&w.a_ctx);
        sync_confirming(&w.b_ctx)
    };

    let plan = synced_after(&one);
    assert_eq!(plan.weakened, [weakened(".env", both.clone(), one.clone())]);
    assert!(synced_after(&both).weakened.is_empty(), "more values");
    assert!(synced_after(&Encryption::File).weakened.is_empty(), "file");
    let plan = synced_after(&Encryption::None);
    assert_eq!(
        plan.weakened,
        [weakened(".env", Encryption::File, Encryption::None)]
    );
}

#[test]
fn a_secret_added_to_a_file_without_encryption_is_exposed_once() {
    let (w, _id) = env_on_both(Encryption::None);
    w.b.write_home(".env", b"PORT=1\nexport API_KEY=k3y-v4lue\n", 0o600);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".env")]);
    assert_eq!(
        plan.exposed,
        [exposed(".env", &["API_KEY"], false)],
        "API_TOKEN and DB_PASSWORD were readable before"
    );
    assert!(!format!("{plan:?}").contains("k3y-v4lue"));

    w.b.write_home(".env", b"PORT=2\nexport API_KEY=n3w\n", 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".env")]);
    assert!(plan.exposed.is_empty(), "already readable: {plan:?}");
}

#[test]
fn each_commented_out_value_of_an_encrypted_name_is_exposed_once() {
    let (w, _id) = env_on_both(dotenv_values(&["API_TOKEN", "DB_PASSWORD"]));
    let commented = |env: &[u8]| {
        w.b.write_home(".env", env, 0o600);
        let plan = sync_confirming(&w.b_ctx);
        assert_eq!(plan.send, [home_path(".env")]);
        assert!(!format!("{plan:?}").contains("s3cr3t"), "{plan:?}");
        plan.exposed
            .iter()
            .flat_map(|exposed| exposed.warning.commented.names())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let none: [&str; 0] = [];

    let edit = b"#API_TOKEN=s3cr3t\nAPI_TOKEN=two\nDB_PASSWORD=p\n";
    assert_eq!(commented(edit), ["API_TOKEN"]);
    let edit = b"# API_TOKEN = s3cr3t\nAPI_TOKEN=two\nDB_PASSWORD=q\n";
    assert_eq!(commented(edit), none, "the same value");
    let edit = b"#API_TOKEN=s3cr3t\n#API_TOKEN=two\nAPI_TOKEN=three\nDB_PASSWORD=q\n";
    assert_eq!(commented(edit), ["API_TOKEN"], "another value");
    let edit = b"#API_TOKEN=two\nAPI_TOKEN=three\nDB_PASSWORD=q\n";
    assert_eq!(commented(edit), none, "a value removed");
}

#[test]
fn a_private_key_added_to_a_file_without_encryption_is_exposed() {
    let (w, _id) = env_on_both(Encryption::None);
    let key = b"-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n-----END OPENSSH PRIVATE KEY-----\n";
    w.b.write_home(".env", key, 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.exposed, [exposed(".env", &[], true)]);
}

#[test]
fn values_encryption_exposes_only_new_secrets_it_does_not_encrypt() {
    let (w, _id) = env_on_both(dotenv_values(&["API_TOKEN"]));
    w.b.write_home(
        ".env",
        b"API_TOKEN=n3w\nDB_PASSWORD=\"p w\"\nPORT=8080\n",
        0o600,
    );
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".env")]);
    assert!(plan.exposed.is_empty(), "an encrypted value: {plan:?}");

    w.b.write_home(
        ".env",
        b"API_TOKEN=n3w\nDB_PASSWORD=\"p w\"\nGITHUB_TOKEN=gh0\nPORT=8080\n",
        0o600,
    );
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.exposed, [exposed(".env", &["GITHUB_TOKEN"], false)]);
}

#[test]
fn file_encryption_exposes_nothing() {
    let (w, _id) = env_on_both(Encryption::File);
    w.b.write_home(".env", b"API_KEY=1\nGITHUB_TOKEN=2\n", 0o600);
    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.send, [home_path(".env")]);
    assert!(plan.exposed.is_empty(), "{plan:?}");
    assert!(plan.weakened.is_empty(), "{plan:?}");
}

#[test]
fn a_home_file_kept_over_a_merge_that_drops_the_encryption_is_exposed() {
    let (w, id) = env_on_both(Encryption::File);
    convert_to(&w.a_ctx, id, &Encryption::None);
    sync_confirming(&w.a_ctx);
    w.b.write_home(".env", b"API_TOKEN=s3cr3t\nAPI_KEY=1\n", 0o600);

    let answers = [
        pass(),
        Answer::Choose(".env", Some(Choice::Mine)),
        Answer::Confirm(true),
    ];
    let plan = sync_plan(&w.b_ctx, answers);
    assert_eq!(plan.send, [home_path(".env")]);
    assert_eq!(
        plan.weakened,
        [weakened(".env", Encryption::File, Encryption::None)]
    );
    assert_eq!(
        plan.exposed,
        [exposed(".env", &["API_KEY", "API_TOKEN"], false)],
        "nothing was readable at HEAD"
    );
}

/// A [`World`] where `~/.env` without encryption is synced, then B changed it to values
/// encryption of `API_TOKEN` without syncing, A sent an edit, and B added `GITHUB_TOKEN` to its
/// home file: a repository conflict on `~/.env`.
fn values_on_b_against_an_edit_on_a() -> World {
    let (w, id) = env_on_both(Encryption::None);
    convert_to(&w.b_ctx, id, &dotenv_values(&["API_TOKEN"]));
    w.a.write_home(".env", b"API_TOKEN=s3cr3t\nPORT=1\n", 0o600);
    sync_confirming(&w.a_ctx);
    w.b.write_home(
        ".env",
        b"API_TOKEN=n3w\nDB_PASSWORD=x\nGITHUB_TOKEN=y\n",
        0o600,
    );
    w
}

#[test]
fn the_remote_side_of_a_repository_conflict_is_weakened_against_head() {
    let w = values_on_b_against_an_edit_on_a();
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert_eq!(
        plan.weakened,
        [weakened(
            ".env",
            dotenv_values(&["API_TOKEN"]),
            Encryption::None
        )]
    );
    assert!(plan.exposed.is_empty(), "nothing is sent: {plan:?}");
}

#[test]
fn this_mac_s_side_of_a_repository_conflict_is_exposed_against_head() {
    let w = values_on_b_against_an_edit_on_a();
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Mine));
    assert_eq!(plan.send, [home_path(".env")]);
    assert!(plan.weakened.is_empty(), "{plan:?}");
    assert_eq!(
        plan.exposed,
        [exposed(".env", &["GITHUB_TOKEN"], false)],
        "DB_PASSWORD was readable at HEAD"
    );
}

/// A [`World`] where `~/.env` without encryption is synced, then B committed an edit of it without
/// pushing, and A changed it to file encryption and synced: a repository conflict on `~/.env`.
fn an_edit_on_b_against_file_encryption_on_a() -> World {
    let (w, id) = env_on_both(Encryption::None);
    w.commit_unpushed_on_b(".env", b"API_TOKEN=s3cr3t\nAPI_KEY=k3y\n", 0o600);
    convert_to(&w.a_ctx, id, &Encryption::File);
    sync_confirming(&w.a_ctx);
    w
}

#[test]
fn this_mac_s_side_of_a_repository_conflict_is_weakened_against_the_remote() {
    let w = an_edit_on_b_against_file_encryption_on_a();
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Mine));
    assert_eq!(
        plan.weakened,
        [weakened(".env", Encryption::File, Encryption::None)]
    );
    assert!(plan.exposed.is_empty(), "committed at HEAD: {plan:?}");
}

#[test]
fn the_remote_s_stronger_side_of_a_repository_conflict_is_not_weakened() {
    let w = an_edit_on_b_against_file_encryption_on_a();
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Theirs));
    assert!(plan.weakened.is_empty(), "{plan:?}");
}

#[test]
fn each_side_of_a_repository_conflict_is_weakened_by_the_values_only_the_other_encrypts() {
    let on_b = dotenv_values(&["API_TOKEN"]);
    let on_a = dotenv_values(&["DB_PASSWORD"]);
    for (choice, before, after) in [(Choice::Mine, &on_a, &on_b), (Choice::Theirs, &on_b, &on_a)] {
        let (w, id) = env_on_both(Encryption::None);
        convert_to(&w.b_ctx, id, &on_b);
        convert_to(&w.a_ctx, id, &on_a);
        sync_confirming(&w.a_ctx);
        let plan = sync_plan(&w.b_ctx, resolving(".env", choice));
        assert_eq!(
            plan.weakened,
            [weakened(".env", before.clone(), after.clone())],
            "{choice:?}"
        );
    }
}

#[test]
fn an_entry_tracked_again_is_weakened_against_the_remote_s_version_it_replaces() {
    let (w, id) = env_on_both(Encryption::None);
    untrack(&w.b_ctx, id);
    track(&w.b, &w.b_ctx, &[(".env", ENV, Encryption::None)], pass());
    convert_to(&w.a_ctx, id, &Encryption::File);
    sync_confirming(&w.a_ctx);
    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Mine));
    assert_eq!(
        plan.weakened,
        [weakened(".env", Encryption::File, Encryption::None)]
    );
}

#[test]
fn encryption_this_mac_weakened_itself_is_not_weakened_without_a_conflict() {
    let (w, id) = env_on_both(Encryption::File);
    convert_to(&w.b_ctx, id, &Encryption::None);
    let plan = sync_confirming(&w.b_ctx);
    assert!(plan.weakened.is_empty(), "{plan:?}");
}

#[test]
fn a_file_new_to_head_is_exposed_against_the_remote_s_version() {
    let w = World::new();
    w.b.write_home(".env", b"API_TOKEN=x\nGITHUB_TOKEN=y\n", 0o600);
    track(&w.a, &w.a_ctx, &[(".env", ENV, Encryption::None)], pass());
    sync_confirming(&w.a_ctx);

    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Mine));
    assert_eq!(plan.send, [home_path(".env")]);
    assert!(plan.weakened.is_empty(), "{plan:?}");
    assert_eq!(plan.exposed, [exposed(".env", &["GITHUB_TOKEN"], false)]);
}

#[test]
fn a_file_sent_for_another_entry_at_its_path_is_exposed_against_that_entry() {
    let (w, id) = env_on_both(dotenv_values(&["API_TOKEN"]));
    untrack(&w.a_ctx, id);
    track(&w.a, &w.a_ctx, &[(".env", ENV, Encryption::None)], pass());
    sync_confirming(&w.a_ctx);
    w.b.write_home(
        ".env",
        b"API_TOKEN=s3cr3t\nDB_PASSWORD=\"p w\"\nGITHUB_TOKEN=y\n",
        0o600,
    );

    let plan = sync_plan(&w.b_ctx, resolving(".env", Choice::Mine));
    assert_eq!(plan.send, [home_path(".env")]);
    assert_eq!(
        plan.weakened,
        [weakened(
            ".env",
            dotenv_values(&["API_TOKEN"]),
            Encryption::None
        )]
    );
    assert_eq!(
        plan.exposed,
        [exposed(".env", &["API_TOKEN", "GITHUB_TOKEN"], false)],
        "DB_PASSWORD was readable in the store of the other entry"
    );
}

#[test]
fn declining_a_weakening_sync_changes_nothing() {
    let (w, id) = env_on_both(Encryption::File);
    convert_to(&w.a_ctx, id, &Encryption::None);
    sync_confirming(&w.a_ctx);
    let unchanged = expect_unchanged(&w.b, &w.remote);

    let outcome = try_sync(&w.b_ctx, [pass(), Answer::Confirm(false)]).unwrap();
    assert_eq!(outcome, SyncOutcome::Cancelled);
    unchanged();
}

#[test]
fn an_entry_at_the_same_path_in_another_case_is_compared_with_the_old_one() {
    let values = dotenv_values(&["API_TOKEN"]);
    let (w, id) = env_on_both(values.clone());
    untrack(&w.a_ctx, id);
    track(&w.a, &w.a_ctx, &[(".Env", ENV, Encryption::None)], pass());
    sync_confirming(&w.a_ctx);

    let plan = sync_confirming(&w.b_ctx);
    assert_eq!(plan.weakened, [weakened(".Env", values, Encryption::None)]);
    assert_eq!(plan.forget, [home_path(".env")]);
    assert!(plan.exposed.is_empty(), "{plan:?}");
}

#[test]
fn a_baseline_store_that_does_not_decode_stops_the_sync_before_anything_changes() {
    let (w, id) = env_on_both(dotenv_values(&["API_TOKEN"]));
    // B commits a corrupt store of the entry and pushes it with git, so that the merge base of the
    // later sync holds it; A takes that commit with git, then replaces the entry with another one
    // at the same path, so only the baseline of the file B sends reads the corrupt store.
    let store = w.b.repo().join(format!("store/{id}"));
    let mut bytes = std::fs::read(&store).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&store, bytes).unwrap();
    w.b.run_git(&["commit", "--quiet", "-am", "Corrupt"]);
    w.b.run_git(&["push", "--quiet", "origin", "HEAD"]);
    w.a.run_git(&["fetch", "--quiet", "origin"]);
    w.a.run_git(&["merge", "--quiet", "--ff-only", "origin/main"]);
    untrack(&w.a_ctx, id);
    track(&w.a, &w.a_ctx, &[(".env", ENV, Encryption::None)], pass());
    sync_confirming(&w.a_ctx);
    let sent: &[u8] = b"API_TOKEN=s3cr3t\nGITHUB_TOKEN=y\n";
    w.b.write_home(".env", sent, 0o600);
    let unchanged = expect_unchanged(&w.b, &w.remote);

    let err = try_sync(
        &w.b_ctx,
        [pass(), Answer::Choose(".env", Some(Choice::Mine))],
    )
    .unwrap_err();
    assert!(matches!(err, Error::CorruptStore), "{err:?}");
    unchanged();
    assert_eq!(w.b.read_home(".env").unwrap(), sent);
}

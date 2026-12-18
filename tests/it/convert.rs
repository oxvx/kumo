use std::os::unix::fs::MetadataExt;

use kumo::crypto::{ContentHash, StoreKeys};
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::data::manifest::Manifest;
use kumo::data::{MAX_STORE_BYTES, MAX_TEXT_BYTES, codec};
use kumo::git::MAX_BLOB_BYTES;
use kumo::ops::convert::{Converted, Inspection, convert, inspect};
use kumo::ops::files::{Changes, NewFile, Scan, Variable, Variables, apply};
use kumo::sync::{Choice, Conflict, ConflictKind, Ctx, Session, tracked_entries};
use kumo::{Error, Source};

use crate::support::{
    Answer, Machine, PASSPHRASE, ScriptedPrompts, World, dotenv_values, expect_unchanged,
    home_path, many_variables, new_pass, pass, point_main_at, resolving, run_git, set_entries,
    snapshot, started, sync_confirming, sync_plan, try_sync, valid_entries,
};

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

/// [`convert`] with `session` and scripted answers.
fn convert_with(
    ctx: &Ctx,
    session: &mut Session,
    id: EntryId,
    to: &Encryption,
    answers: impl IntoIterator<Item = Answer>,
) -> kumo::Result<Option<Converted>> {
    convert(ctx, session, &mut ScriptedPrompts::new(answers), id, to)
}

/// The bytes of `path` at `HEAD` of `m`.
fn show_head(m: &Machine, path: &str) -> Vec<u8> {
    run_git(
        &m.repo(),
        &m.env.git_env,
        &["show", &format!("HEAD:{path}")],
    )
}

/// The store of entry `id` committed at `HEAD` of `m`.
fn head_store(m: &Machine, id: EntryId) -> Vec<u8> {
    show_head(m, &format!("store/{id}"))
}

/// Opens the sealed key at `HEAD` of `m` with [`PASSPHRASE`] and decodes the store of entry `id`
/// committed there.
fn decode_head(m: &Machine, id: EntryId) -> Vec<u8> {
    let data_key = Manifest::from_toml(&show_head(m, "kumo.toml"))
        .unwrap()
        .sealed_key
        .unwrap()
        .open(&PASSPHRASE.into())
        .unwrap();
    let entry = Entry::from_toml(id, &show_head(m, &format!("entries/{id}.toml"))).unwrap();
    codec::decode(
        id,
        &entry,
        &StoreKeys::derive(&data_key),
        &head_store(m, id),
    )
    .unwrap()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn every_pair_of_encryptions_converts_without_the_home_file() {
    let (_remote, m, ctx) = started();
    let id = track(&m, &ctx, &[(".env", ENV, Encryption::None)], new_pass())[0];
    let recorded = m.recorded_hash(id);
    std::fs::remove_file(m.home().join(".env")).unwrap();

    let a = dotenv_values(&["API_TOKEN"]);
    let b = dotenv_values(&["API_TOKEN", "DB_PASSWORD"]);
    let none = Encryption::None;
    let file = Encryption::File;
    let walk = [
        &none, &file, &none, &a, &none, &b, &file, &a, &file, &b, &a, &b, &none,
    ];
    let mut session = Session::default();
    for (step, pair) in walk.windows(2).enumerate() {
        let (from, to) = (pair[0], pair[1]);
        let answers = if step == 0 { vec![pass()] } else { Vec::new() };
        let converted = convert_with(&ctx, &mut session, id, to, answers)
            .unwrap()
            .unwrap();
        assert_eq!(
            converted,
            Converted {
                id,
                path: home_path(".env"),
                from: from.clone(),
                to: to.clone(),
            }
        );

        let label = format!("{} to {}", from.name(), to.name());
        assert_eq!(
            tracked_entries(&ctx).unwrap()[&id].encryption,
            *to,
            "{label}"
        );
        let stored = head_store(&m, id);
        let header: &[u8] = match to {
            Encryption::None => b"KUMO1N",
            Encryption::File => b"KUMO1F",
            Encryption::Values(_) => b"KUMO1V",
        };
        assert!(stored.starts_with(header), "{label}");
        assert_eq!(decode_head(&m, id), ENV, "{label}");
        assert_eq!(m.recorded_hash(id), recorded, "{label}");
        assert_eq!(
            m.last_subject(),
            format!("Change encryption of ~/.env to {}", to.name())
        );
        m.assert_clean();
        if *to == file {
            assert!(!contains(&stored, b"s3cr3t"), "{label}");
        }
        if let Encryption::Values(_) = to {
            assert!(!contains(&stored, b"s3cr3t"), "{label}");
            assert_eq!(contains(&stored, b"p w"), *to == a, "{label}");
            assert!(contains(&stored, b"PORT=8080"), "{label}");
        }
    }
    assert_eq!(m.read_home(".env"), None);
}

#[test]
fn a_wrong_or_cancelled_passphrase_changes_nothing() {
    let (_remote, m, ctx) = started();
    let id = track(&m, &ctx, &[(".env", ENV, Encryption::File)], new_pass())[0];
    let before = snapshot(&m, &ctx);
    let wrong = |retry| Answer::Passphrase {
        retry,
        reply: Some("wrong"),
    };

    let mut session = Session::default();
    let err = convert_with(
        &ctx,
        &mut session,
        id,
        &Encryption::None,
        [wrong(false), wrong(true), wrong(true)],
    )
    .unwrap_err();
    assert!(matches!(err, Error::WrongPassphrase), "{err}");
    assert_eq!(snapshot(&m, &ctx), before);
    m.assert_clean();

    let cancelled = Answer::Passphrase {
        retry: false,
        reply: None,
    };
    let result = convert_with(&ctx, &mut session, id, &Encryption::None, [cancelled]);
    assert_eq!(result.unwrap(), None);
    assert_eq!(snapshot(&m, &ctx), before);
    m.assert_clean();
}

#[test]
fn inspecting_with_a_cancelled_passphrase_gives_nothing() {
    let (_remote, m, ctx) = started();
    let id = track(&m, &ctx, &[(".env", ENV, Encryption::File)], new_pass())[0];
    let cancelled = Answer::Passphrase {
        retry: false,
        reply: None,
    };
    let result = inspect(
        &ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new([cancelled]),
        id,
    );
    assert_eq!(result.unwrap(), None);
}

#[test]
fn an_entry_without_a_sealed_key_is_refused_before_any_question() {
    let (_remote, m, ctx) = started();
    let id = track(&m, &ctx, &[(".env", ENV, Encryption::File)], new_pass())[0];
    let manifest = Manifest { sealed_key: None }.to_toml().unwrap();
    m.write("kumo.toml", manifest.as_bytes());
    m.run_git(&["commit", "--quiet", "-am", "Remove the sealed key"]);
    let before = snapshot(&m, &ctx);

    let check = |err: Error| match err {
        Error::InvalidManifest(message) => {
            assert_eq!(message, "entries exist but there is no sealed key");
        }
        other => panic!("{other}"),
    };
    let mut session = Session::default();
    check(convert_with(&ctx, &mut session, id, &Encryption::None, []).unwrap_err());
    check(inspect(&ctx, &mut session, &mut ScriptedPrompts::new([]), id).unwrap_err());
    assert_eq!(snapshot(&m, &ctx), before);
    m.assert_clean();
}

#[test]
fn an_unknown_entry_or_the_same_encryption_is_refused_before_any_question() {
    let (_remote, m, ctx) = started();
    let mut session = Session::default();
    let unknown = EntryId::generate().unwrap();
    let err = convert_with(&ctx, &mut session, unknown, &Encryption::File, []).unwrap_err();
    assert!(matches!(err, Error::NotTracked), "{err}");

    let id = track(&m, &ctx, &[(".env", ENV, Encryption::File)], new_pass())[0];
    let before = snapshot(&m, &ctx);
    let err = convert_with(&ctx, &mut session, unknown, &Encryption::None, []).unwrap_err();
    assert!(matches!(err, Error::NotTracked), "{err}");
    let err = inspect(&ctx, &mut session, &mut ScriptedPrompts::new([]), unknown).unwrap_err();
    assert!(matches!(err, Error::NotTracked), "{err}");
    let err = convert_with(&ctx, &mut session, id, &Encryption::File, []).unwrap_err();
    assert!(matches!(err, Error::NothingToCommit), "{err}");
    assert_eq!(snapshot(&m, &ctx), before);
    m.assert_clean();
}

#[test]
fn content_values_encryption_cannot_encode_is_refused() {
    // Each content with its error, in `Debug` form.
    let cases: [(&str, &[u8], &str); 3] = [
        (
            ".a",
            b"API_TOKEN=\"s3cr3t\nPORT=8080\n",
            r#"CannotEncode { path: "~/.a", source: UnclosedQuote { identifier: "API_TOKEN", line: 1 } }"#,
        ),
        (
            ".b",
            b"API_TOKEN=x\nnot an s3cr3t assignment\n",
            r#"CannotEncode { path: "~/.b", source: UnparseableLine { line: 2 } }"#,
        ),
        (
            ".c",
            b"API_TOKEN=s3cr3t\xff\n",
            r#"CannotEncode { path: "~/.c", source: NotUtf8 }"#,
        ),
    ];
    let (_remote, m, ctx) = started();
    let files: Vec<(&str, &[u8], Encryption)> = cases
        .iter()
        .map(|(rel, content, _)| (*rel, *content, Encryption::File))
        .collect();
    let ids = track(&m, &ctx, &files, new_pass());
    let before = snapshot(&m, &ctx);
    let mut session = Session::default();
    for (step, ((rel, _, expected), id)) in cases.iter().zip(ids).enumerate() {
        let answers = if step == 0 { vec![pass()] } else { Vec::new() };
        let to = dotenv_values(&["API_TOKEN"]);
        let err = convert_with(&ctx, &mut session, id, &to, answers).unwrap_err();
        assert_eq!(format!("{err:?}"), *expected, "{rel}");
        assert_eq!(
            err.to_string(),
            format!("cannot encrypt the values of '~/{rel}'")
        );
        assert_eq!(snapshot(&m, &ctx), before, "{rel}");
        m.assert_clean();
    }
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

#[test]
fn inspecting_then_converting_asks_for_the_passphrase_once() {
    let (_remote, m, ctx) = started();
    let id = track(&m, &ctx, &[(".env", ENV, Encryption::File)], new_pass())[0];
    std::fs::remove_file(m.home().join(".env")).unwrap();
    let mut session = Session::default();

    let inspection = inspect(&ctx, &mut session, &mut ScriptedPrompts::new([pass()]), id)
        .unwrap()
        .unwrap();
    let variable = |name: &str, suggested| Variable {
        name: name.to_owned(),
        suggested,
        open_quote: false,
    };
    let Inspection {
        id: inspected,
        path,
        encryption,
        scan: Scan { warning, variables },
    } = inspection;
    assert_eq!(inspected, id);
    assert_eq!(path, home_path(".env"));
    assert_eq!(encryption, Encryption::File);
    assert_eq!(warning.names, ["API_TOKEN", "DB_PASSWORD"]);
    assert!(!warning.is_empty());
    assert_eq!(
        variables,
        Variables::Offered(vec![
            variable("API_TOKEN", true),
            variable("DB_PASSWORD", true),
            variable("PORT", false),
        ])
    );

    let to = dotenv_values(&["API_TOKEN", "DB_PASSWORD"]);
    convert_with(&ctx, &mut session, id, &to, [])
        .unwrap()
        .unwrap();
    assert_eq!(decode_head(&m, id), ENV);
    assert_eq!(m.read_home(".env"), None);
}

/// A [`World`] where both machines track `~/.env` with file encryption and are synced, after which
/// A converted it to values encryption of `API_TOKEN` and pushed. Returns the entry and that
/// encryption.
fn converted_on_a() -> (World, EntryId, Encryption) {
    let w = World::new();
    let id = track(&w.a, &w.a_ctx, &[(".env", ENV, Encryption::File)], pass())[0];
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    assert_eq!(w.b.read_home(".env").unwrap(), ENV);
    let to = dotenv_values(&["API_TOKEN"]);
    convert_with(&w.a_ctx, &mut Session::default(), id, &to, [pass()])
        .unwrap()
        .unwrap();
    sync_confirming(&w.a_ctx);
    assert_eq!(w.a.git().head().unwrap(), Some(w.remote.branch_tip("main")));
    (w, id, to)
}

/// The inode and modification time of `~/<rel>` on `m`.
fn file_identity(m: &Machine, rel: &str) -> (u64, i64, i64) {
    let meta = std::fs::metadata(m.home().join(rel)).unwrap();
    (meta.ino(), meta.mtime(), meta.mtime_nsec())
}

#[test]
fn a_converted_entry_reaches_another_machine_without_writing_its_file() {
    let (w, id, to) = converted_on_a();
    let recorded = w.b.recorded_hash(id);
    assert_eq!(recorded, ContentHash::of(ENV));
    let before = file_identity(&w.b, ".env");

    let plan = sync_confirming(&w.b_ctx);
    assert!(plan.send.is_empty(), "{plan:?}");
    assert!(plan.receive.is_empty(), "{plan:?}");
    assert!(plan.resolved.is_empty(), "{plan:?}");
    assert_eq!(w.b.read_home(".env").unwrap(), ENV);
    assert_eq!(file_identity(&w.b, ".env"), before);
    assert_eq!(w.b.recorded_hash(id), recorded);

    assert_eq!(w.b.git().head().unwrap(), w.a.git().head().unwrap());
    assert_eq!(tracked_entries(&w.b_ctx).unwrap()[&id].encryption, to);
    assert!(head_store(&w.b, id).starts_with(b"KUMO1V"));
    assert_eq!(decode_head(&w.b, id), ENV);
    w.b.assert_clean();
}

#[test]
fn a_local_edit_on_another_machine_meets_a_converted_entry_as_a_home_conflict() {
    const EDITED: &[u8] = b"API_TOKEN=n3w-s3cr3t-edit\nDB_PASSWORD=\"p w\"\nPORT=8080\n";
    let (w, id, to) = converted_on_a();
    w.b.write_home(".env", EDITED, 0o600);

    let expected = to.clone();
    let inspect = Box::new(move |conflict: &Conflict| {
        assert_eq!(conflict.kind, ConflictKind::Home);
        assert_eq!(conflict.mine.as_ref().unwrap().bytes, EDITED);
        let theirs = conflict.theirs.as_ref().unwrap();
        assert_eq!(theirs.bytes, ENV);
        assert_eq!(theirs.entry.encryption, expected);
    });
    let answers = [
        pass(),
        Answer::Inspect(inspect, Some(Choice::Mine)),
        Answer::Confirm(true),
    ];
    let plan = sync_plan(&w.b_ctx, answers);
    assert_eq!(plan.send, [home_path(".env")]);
    assert_eq!(plan.resolved.len(), 1, "{plan:?}");
    assert_eq!(plan.resolved[0].kind, ConflictKind::Home);
    assert_eq!(plan.resolved[0].choice, Choice::Mine);

    assert_eq!(tracked_entries(&w.b_ctx).unwrap()[&id].encryption, to);
    let stored = head_store(&w.b, id);
    assert!(stored.starts_with(b"KUMO1V"));
    assert!(!contains(&stored, b"n3w-s3cr3t-edit"));
    assert_eq!(decode_head(&w.b, id), EDITED);
    assert_eq!(w.b.recorded_hash(id), ContentHash::of(EDITED));
    assert_eq!(w.b.git().head().unwrap(), Some(w.remote.branch_tip("main")));

    let plan = sync_confirming(&w.a_ctx);
    assert_eq!(plan.receive, [home_path(".env")]);
    assert_eq!(w.a.read_home(".env").unwrap(), EDITED);
    assert_eq!(w.a.recorded_hash(id), ContentHash::of(EDITED));
    assert_eq!(w.a.git().head().unwrap(), w.b.git().head().unwrap());
}

#[test]
fn a_conversion_whose_entry_file_would_be_too_large_is_refused_before_any_question() {
    let (_remote, a, ctx) = started();
    let (content, names) = many_variables(3000);
    let ids = track(
        &a,
        &ctx,
        &[(".env", &content, Encryption::File)],
        new_pass(),
    );
    let before = snapshot(&a, &ctx);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let to = dotenv_values(&names);
    let err = convert_with(&ctx, &mut Session::default(), ids[0], &to, []).unwrap_err();
    assert!(
        matches!(err, Error::EntryFileTooLarge { limit } if limit == MAX_TEXT_BYTES),
        "{err}"
    );
    assert_eq!(snapshot(&a, &ctx), before);
    a.assert_clean();
}

#[test]
fn a_conversion_past_the_limit_on_stores_is_refused_before_the_data_repository_changes() {
    let (remote, a, ctx) = started();
    let ids = track(
        &a,
        &ctx,
        &[(".env", b"A=1\n", Encryption::File)],
        new_pass(),
    );
    sync_confirming(&ctx);
    let old = head_store(&a, ids[0]).len();
    let max_store_file = usize::try_from(MAX_BLOB_BYTES).unwrap();
    assert_eq!(MAX_STORE_BYTES, 16 * MAX_BLOB_BYTES);
    let commit = remote.commit_top(|remote, top| {
        let full = remote.write_blob(&vec![0; max_store_file]);
        let rest = remote.write_blob(&vec![0; max_store_file - old]);
        let mut added = valid_entries(remote, 1, 15, &full);
        added.extend(valid_entries(remote, 16, 1, &rest));
        set_entries(remote, top, Some("main"), &added);
    });
    point_main_at(&a, &commit);
    let before = snapshot(&a, &ctx);

    let to = dotenv_values(&["A"]);
    let err = convert_with(&ctx, &mut Session::default(), ids[0], &to, [pass()]).unwrap_err();
    assert!(
        matches!(
            err,
            Error::StoreTooLarge {
                limit: MAX_STORE_BYTES,
                from: Source::Change
            }
        ),
        "{err}"
    );
    assert_eq!(snapshot(&a, &ctx), before);
}

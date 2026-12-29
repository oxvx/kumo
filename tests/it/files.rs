use std::os::unix::fs::{PermissionsExt, symlink};

use kumo::data::entry::{Encryption, EntryId};
use kumo::data::syntax::dotenv::OpenEnd;
use kumo::data::{MAX_ENTRIES, MAX_STORE_BYTES, MAX_TEXT_BYTES};
use kumo::git::MAX_BLOB_BYTES;
use kumo::ops::files::{
    AddedFile, Applied, Changes, FileRow, FileState, Group, NewFile, Refusal, Scan, Variable,
    Variables, apply, list_files,
};
use kumo::sync::{Ctx, Session, status, tracked_entries};
use kumo::{Error, Source};

use crate::support::{
    Answer, ScriptedPrompts, World, add, dotenv_values, home_path, many_variables, new_pass, pass,
    pass_and_confirm, point_main_at, set_entries, snapshot, started, sync_confirming, sync_plan,
    valid_entries,
};

/// [`apply`] with a new session and scripted answers.
fn apply_files(
    ctx: &Ctx,
    changes: &Changes,
    answers: impl IntoIterator<Item = Answer>,
) -> kumo::Result<Option<Applied>> {
    apply(
        ctx,
        &mut Session::default(),
        &mut ScriptedPrompts::new(answers),
        changes,
    )
}

fn adding(rel: &str, encryption: Encryption) -> NewFile {
    NewFile {
        path: home_path(rel),
        encryption,
    }
}

/// The group, path and state of each row, with paths relative to the home directory.
fn rows(list: &[FileRow]) -> Vec<(Group, String, &FileState)> {
    list.iter()
        .map(|row| (row.group, row.path.as_str()[2..].to_owned(), &row.state))
        .collect()
}

#[test]
fn only_existing_catalog_files_and_the_tracked_files_are_listed_by_group() {
    let w = World::new();
    let testrc = w.a.add(&w.a_ctx, ".testrc", b"t\n", 0o600, pass());
    w.a.write_home(".gitconfig", b"[github]\n\ttoken = gho_x\n", 0o600);
    std::fs::create_dir_all(w.a.home().join(".config/git/config")).unwrap();
    w.a.write_home(".tmux.conf", b"set -g mouse on\n", 0o600);
    symlink(w.a.home().join("gone"), w.a.home().join(".vimrc")).unwrap();

    let list = list_files(&w.a_ctx, &[]).unwrap();
    let rows = rows(&list);
    assert_eq!(
        rows.iter()
            .map(|(g, p, _)| (*g, p.as_str()))
            .collect::<Vec<_>>(),
        [
            (Group::Shell, ".zshrc"),
            (Group::Git, ".config/git/config"),
            (Group::Git, ".gitconfig"),
            (Group::Terminal, ".tmux.conf"),
            (Group::Other, ".testrc"),
        ]
    );
    assert_eq!(
        *rows[0].2,
        FileState::Tracked {
            id: w.zshrc,
            encryption: Encryption::File
        }
    );
    assert_eq!(*rows[1].2, FileState::Refused(Refusal::NotAFile));
    let FileState::Addable(Scan {
        warning, variables, ..
    }) = rows[2].2
    else {
        panic!("{:?}", rows[2]);
    };
    assert_eq!(warning.names, ["token"]);
    assert_eq!(*variables, Variables::Unparseable { line: 1 });
    assert!(matches!(rows[3].2, FileState::Addable(_)));
    assert!(matches!(rows[4].2, FileState::Tracked { id, .. } if *id == testrc));
}

#[test]
fn addable_files_offer_their_variables() {
    let (_remote, a, ctx) = started();
    a.write_home(
        ".env",
        b"# app\nPORT=8080\nexport API_KEY=x\nNOTE=\"open\n",
        0o600,
    );
    a.write_home(".blob", b"\x00\xff\xfe\n", 0o600);
    a.write_home(".blank", b"", 0o600);
    let list = list_files(
        &ctx,
        &[home_path(".env"), home_path(".blob"), home_path(".blank")],
    )
    .unwrap();
    let variables: Vec<(String, &Variables)> = rows(&list)
        .into_iter()
        .map(|(_, path, state)| match state {
            FileState::Addable(scan) => (path, &scan.variables),
            state => panic!("{path}: {state:?}"),
        })
        .collect();
    let variable = |name: &str, suggested, open_end| Variable {
        name: name.to_owned(),
        suggested,
        open_end,
    };
    assert_eq!(
        variables,
        [
            (".blank".to_owned(), &Variables::Offered(Vec::new())),
            (".blob".to_owned(), &Variables::NotUtf8),
            (
                ".env".to_owned(),
                &Variables::Offered(vec![
                    variable("PORT", false, None),
                    variable("API_KEY", true, None),
                    variable("NOTE", false, Some(OpenEnd::Quote)),
                ])
            ),
        ]
    );
}

#[test]
fn a_typed_path_is_listed_even_when_missing_or_in_the_catalog() {
    let (_remote, _a, ctx) = started();
    let list = list_files(&ctx, &[home_path(".vimrc"), home_path(".nope")]).unwrap();
    let rows = rows(&list);
    assert_eq!(
        rows.iter()
            .map(|(g, p, s)| (*g, p.as_str(), *s))
            .collect::<Vec<_>>(),
        [
            (Group::Editor, ".vimrc", &FileState::Missing),
            (Group::Other, ".nope", &FileState::Missing),
        ]
    );
}

#[test]
fn a_file_tracked_at_another_path_and_typed_paths_are_shown() {
    let w = World::new();
    w.a.add(&w.a_ctx, ".testrc", b"t\n", 0o600, pass());
    std::fs::hard_link(w.a.home().join(".testrc"), w.a.home().join(".gitconfig")).unwrap();
    symlink(w.a.repo().join("kumo.toml"), w.a.home().join(".link")).unwrap();
    std::fs::File::create(w.a.home().join(".big"))
        .unwrap()
        .set_len(10 * 1024 * 1024 + 1)
        .unwrap();
    w.a.write_home(".locked", b"x\n", 0o000);

    let typed = [".other", ".TESTRC", ".link", ".big", ".locked"].map(home_path);
    let list = list_files(&w.a_ctx, &typed).unwrap();
    let rows = rows(&list);
    let state = |rel: &str| rows.iter().find(|(_, p, _)| p == rel).map(|(_, _, s)| *s);
    assert_eq!(
        state(".gitconfig"),
        Some(&FileState::SameFileAs(home_path(".testrc")))
    );
    assert_eq!(state(".other"), Some(&FileState::Missing));
    assert_eq!(state(".TESTRC"), None, "the same path in another case");
    assert_eq!(state(".link"), Some(&FileState::Refused(Refusal::InRoot)));
    assert!(
        matches!(
            state(".big"),
            Some(FileState::Refused(Refusal::TooLarge { .. }))
        ),
        "{:?}",
        state(".big")
    );
    assert_eq!(
        state(".locked"),
        Some(&FileState::Refused(Refusal::Other(
            "permission denied".to_owned()
        )))
    );
}

#[test]
fn stopping_tracking_and_adding_make_one_commit() {
    let w = World::new();
    w.a.write_home(".a", b"a\n", 0o600);
    w.a.write_home(".b", b"API_KEY=1\n", 0o600);
    let before = w.a.git().head().unwrap().unwrap();
    let changes = Changes {
        untrack: vec![w.zshrc],
        add: vec![
            adding(".a", Encryption::File),
            adding(".b", Encryption::None),
        ],
    };

    let applied = apply_files(&w.a_ctx, &changes, [pass()]).unwrap().unwrap();
    assert_eq!(applied.untracked, [home_path(".zshrc")]);
    let added: Vec<_> = applied.added.iter().map(|file| file.path.clone()).collect();
    assert_eq!(added, [home_path(".a"), home_path(".b")]);
    assert_eq!(w.a.last_subject(), "Stop tracking ~/.zshrc, add 2 files");
    let head = w.a.git().head().unwrap().unwrap();
    assert_eq!(
        w.a.git().divergence(&before).unwrap().ahead,
        1,
        "one commit"
    );
    let mut committed = w.a.changed_paths(&before, &head);
    committed.sort();
    let (a, b) = (applied.added[0].id, applied.added[1].id);
    let mut expected = Vec::new();
    for id in [w.zshrc, a, b] {
        expected.push(format!("entries/{id}.toml"));
        expected.push(format!("store/{id}"));
    }
    expected.sort();
    assert_eq!(committed, expected);
    let b_entry = std::fs::read_to_string(w.a.repo().join(format!("entries/{b}.toml"))).unwrap();
    assert!(b_entry.contains("encryption = \"none\""), "{b_entry}");

    let state = w.a.state();
    let recorded: Vec<EntryId> = state.recorded.keys().copied().collect();
    let mut both = vec![a, b];
    both.sort();
    assert_eq!(recorded, both);
    assert_eq!(state.base_commit, Some(head));
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 1\n");
    w.a.assert_clean();
}

#[test]
fn stopping_tracking_alone_asks_nothing() {
    let w = World::new();
    let changes = Changes {
        untrack: vec![w.zshrc],
        add: Vec::new(),
    };
    let applied = apply_files(&w.a_ctx, &changes, []).unwrap().unwrap();
    assert_eq!(applied.untracked, [home_path(".zshrc")]);
    assert_eq!(w.a.last_subject(), "Stop tracking ~/.zshrc");
    assert!(tracked_entries(&w.a_ctx).unwrap().is_empty());
    assert!(w.a.state().recorded.is_empty());
    assert_eq!(w.a.read_home(".zshrc").unwrap(), b"zsh 1\n");
}

#[test]
fn a_change_that_fails_or_is_cancelled_changes_nothing() {
    let w = World::new();
    w.a.write_home(".ok", b"ok\n", 0o600);
    let before = snapshot(&w.a, &w.a_ctx);
    let check = || {
        assert_eq!(snapshot(&w.a, &w.a_ctx), before);
        w.a.assert_clean();
        assert!(
            w.a.repo()
                .join(format!("entries/{}.toml", w.zshrc))
                .exists(),
            "the entry file is back in the work tree"
        );
    };
    let with = |add: Vec<NewFile>| Changes {
        untrack: vec![w.zshrc],
        add,
    };

    let missing = with(vec![
        adding(".ok", Encryption::File),
        adding(".missing", Encryption::File),
    ]);
    let err = apply_files(&w.a_ctx, &missing, []).unwrap_err();
    assert!(matches!(err, Error::HomeFileMissing { .. }), "{err}");
    check();

    let cancelled = Answer::Passphrase {
        retry: false,
        reply: None,
    };
    let ok = with(vec![adding(".ok", Encryption::File)]);
    assert_eq!(apply_files(&w.a_ctx, &ok, [cancelled]).unwrap(), None);
    check();

    let unknown = Changes {
        untrack: vec![EntryId::generate().unwrap()],
        add: Vec::new(),
    };
    let err = apply_files(&w.a_ctx, &unknown, []).unwrap_err();
    assert!(matches!(err, Error::NotTracked), "{err}");
    check();

    let twice = Changes {
        untrack: vec![w.zshrc, w.zshrc],
        add: Vec::new(),
    };
    let err = apply_files(&w.a_ctx, &twice, []).unwrap_err();
    assert!(
        matches!(&err, Error::SelectedTwice { path } if path == "~/.zshrc"),
        "{err}"
    );
    check();

    let World {
        a, a_ctx, zshrc, ..
    } = w;
    drop(a_ctx);
    let ctx = a.open_without_identity().unwrap();
    let untrack = Changes {
        untrack: vec![zshrc],
        add: Vec::new(),
    };
    let err = apply_files(&ctx, &untrack, []).unwrap_err();
    assert!(matches!(err, Error::GitIdentityMissing), "{err}");
    assert_eq!(snapshot(&a, &ctx), before);
    a.assert_clean();
}

#[test]
fn a_file_chosen_twice_is_refused_and_an_untracked_one_can_come_back() {
    let w = World::new();
    w.a.write_home(".a", b"a\n", 0o600);
    std::fs::hard_link(w.a.home().join(".a"), w.a.home().join(".c")).unwrap();
    for second in [".c", ".A"] {
        let changes = Changes {
            untrack: Vec::new(),
            add: vec![
                adding(".a", Encryption::File),
                adding(second, Encryption::None),
            ],
        };
        let err = apply_files(&w.a_ctx, &changes, []).unwrap_err();
        assert!(
            matches!(&err, Error::SelectedTwice { path } if *path == format!("~/{second}")),
            "{err}"
        );
    }
    let other_case = Changes {
        untrack: Vec::new(),
        add: vec![adding(".ZSHRC", Encryption::File)],
    };
    let err = apply_files(&w.a_ctx, &other_case, []).unwrap_err();
    assert!(
        matches!(&err, Error::AlreadyTracked { path } if path == "~/.ZSHRC"),
        "{err}"
    );

    let again = Changes {
        untrack: vec![w.zshrc],
        add: vec![adding(".zshrc", Encryption::None)],
    };
    let applied = apply_files(&w.a_ctx, &again, [pass()]).unwrap().unwrap();
    let AddedFile { id, path } = &applied.added[0];
    assert_ne!(*id, w.zshrc);
    assert_eq!(*path, home_path(".zshrc"));
    assert_eq!(w.a.last_subject(), "Stop tracking ~/.zshrc, add ~/.zshrc");
    let entries = tracked_entries(&w.a_ctx).unwrap();
    assert_eq!(entries[id].encryption, Encryption::None);
}

#[test]
fn the_first_files_added_together_ask_for_one_new_passphrase() {
    let (_remote, a, ctx) = started();
    a.write_home(".a", b"a\n", 0o600);
    a.write_home(".b", b"b\n", 0o600);
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![
            adding(".a", Encryption::File),
            adding(".b", Encryption::None),
        ],
    };
    let applied = apply_files(&ctx, &changes, [new_pass()]).unwrap().unwrap();
    assert_eq!(applied.added.len(), 2);
    assert_eq!(a.last_subject(), "Add 2 files");
    assert_eq!(tracked_entries(&ctx).unwrap().len(), 2);
}

#[test]
fn a_file_no_longer_tracked_on_one_machine_is_forgotten_on_the_other() {
    let w = World::new();
    let changes = Changes {
        untrack: vec![w.zshrc],
        add: Vec::new(),
    };
    apply_files(&w.a_ctx, &changes, []).unwrap();
    sync_plan(&w.a_ctx, [Answer::Confirm(true)]);
    w.b.write_home(".zshrc", b"edited on b\n", 0o600);

    let plan = sync_plan(&w.b_ctx, [Answer::Confirm(true)]);
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert_eq!(plan.forget_edited, [home_path(".zshrc")].into());
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"edited on b\n");
    assert!(w.b.state().recorded.is_empty());
    assert!(tracked_entries(&w.b_ctx).unwrap().is_empty());
}

#[test]
fn a_file_forgotten_unchanged_or_missing_is_not_marked_as_edited() {
    for remove in [false, true] {
        let w = World::new();
        let changes = Changes {
            untrack: vec![w.zshrc],
            add: Vec::new(),
        };
        apply_files(&w.a_ctx, &changes, []).unwrap();
        sync_plan(&w.a_ctx, [Answer::Confirm(true)]);
        if remove {
            std::fs::remove_file(w.b.home().join(".zshrc")).unwrap();
        }

        let plan = sync_plan(&w.b_ctx, [Answer::Confirm(true)]);
        assert_eq!(plan.forget, [home_path(".zshrc")]);
        assert!(plan.forget_edited.is_empty(), "removed: {remove}");
    }
}

#[test]
fn a_file_forgotten_and_added_again_under_its_path_is_not_marked_as_edited() {
    let w = World::new();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    let changes = Changes {
        untrack: vec![w.zshrc],
        add: vec![adding(".zshrc", Encryption::File)],
    };
    apply_files(&w.a_ctx, &changes, [pass()]).unwrap();
    sync_confirming(&w.a_ctx);
    w.b.write_home(".zshrc", b"zsh 2\n", 0o600);

    let plan = sync_plan(&w.b_ctx, pass_and_confirm());
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert!(plan.forget_edited.is_empty());
    assert_eq!(w.b.state().recorded.len(), 1);
}

#[test]
fn a_forgotten_file_that_cannot_be_read_is_not_marked_and_does_not_stop_the_sync() {
    let w = World::new();
    let changes = Changes {
        untrack: vec![w.zshrc],
        add: Vec::new(),
    };
    apply_files(&w.a_ctx, &changes, []).unwrap();
    sync_plan(&w.a_ctx, [Answer::Confirm(true)]);
    let path = w.b.home().join(".zshrc");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    let plan = sync_plan(&w.b_ctx, [Answer::Confirm(true)]);
    assert_eq!(plan.forget, [home_path(".zshrc")]);
    assert!(plan.forget_edited.is_empty());
    assert!(w.b.state().recorded.is_empty());
}

#[test]
fn a_head_whose_entries_or_store_is_not_a_directory_is_refused() {
    const ENTRIES: &str = "entries/ is a file, a symlink or a submodule";
    const STORE: &str = "store/ is a file, a symlink or a submodule";
    let cases = [
        ("entries", true, ENTRIES),
        ("store", true, STORE),
        ("entries", false, ENTRIES),
    ];
    for (dir, as_link, expected) in cases {
        let (_remote, a, ctx) = started();
        a.add(&ctx, ".zshrc", b"zsh 1\n", 0o600, new_pass());
        let path = a.repo().join(dir);
        std::fs::remove_dir_all(&path).unwrap();
        if as_link {
            symlink("missing", &path).unwrap();
        } else {
            std::fs::write(&path, b"not a directory\n").unwrap();
        }
        a.run_git(&["add", "-A", dir]);
        a.run_git(&["commit", "--quiet", "-m", "Replace"]);

        let check = |err: Error| match err {
            Error::InvalidRepoLayout {
                reason,
                from: Source::ThisMac,
            } => assert_eq!(reason, expected, "{dir}"),
            other => panic!("{dir}: {other}"),
        };
        check(status(&ctx).unwrap_err());
        check(tracked_entries(&ctx).unwrap_err());
        check(list_files(&ctx, &[]).unwrap_err());
    }
}

#[test]
fn a_file_added_with_values_encryption_reaches_another_machine() {
    const ENV: &[u8] = b"API_TOKEN=s3cr3t\nDB_PASSWORD=\"p w\"\nPORT=8080\n";
    let w = World::new();
    w.a.write_home(".env", ENV, 0o600);
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![adding(".env", dotenv_values(&["DB_PASSWORD", "API_TOKEN"]))],
    };
    let applied = apply_files(&w.a_ctx, &changes, [pass()]).unwrap().unwrap();
    let id = applied.added[0].id;

    let entry = std::fs::read_to_string(w.a.repo().join(format!("entries/{id}.toml"))).unwrap();
    for line in [
        "encryption = \"values\"",
        "syntax = \"dotenv\"",
        "secrets = [\"API_TOKEN\", \"DB_PASSWORD\"]",
    ] {
        assert!(entry.contains(line), "{entry}");
    }
    let stored = std::fs::read(w.a.repo().join(format!("store/{id}"))).unwrap();
    assert!(stored.starts_with(b"KUMO1V"));
    let contains = |needle: &[u8]| stored.windows(needle.len()).any(|window| window == needle);
    assert!(!contains(b"s3cr3t"));
    assert!(!contains(b"p w"));
    assert!(contains(b"PORT=8080"));

    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    assert_eq!(w.b.read_home(".env").unwrap(), ENV);
}

#[test]
fn a_file_values_encryption_cannot_encode_is_refused_before_any_question() {
    // Each content with its error, in `Debug` form.
    let cases: [(&[u8], &str); 4] = [
        (
            b"API_TOKEN=\"s3cr3t\nPORT=8080\n",
            r#"CannotEncode { path: "~/.env", source: UnclosedQuote { identifier: "API_TOKEN", line: 1 } }"#,
        ),
        (
            b"API_TOKEN=s3cr3t\\\nMORE==\n",
            r#"CannotEncode { path: "~/.env", source: TrailingBackslash { identifier: "API_TOKEN", line: 1 } }"#,
        ),
        (
            b"API_TOKEN=x\nnot an s3cr3t assignment\n",
            r#"CannotEncode { path: "~/.env", source: UnparseableLine { line: 2 } }"#,
        ),
        (
            b"API_TOKEN=s3cr3t\xff\n",
            r#"CannotEncode { path: "~/.env", source: NotUtf8 }"#,
        ),
    ];
    let w = World::new();
    let (_remote, fresh, fresh_ctx) = started();
    for (m, ctx) in [(&w.a, &w.a_ctx), (&fresh, &fresh_ctx)] {
        m.write_home(".testrc", b"t\n", 0o600);
        let before = snapshot(m, ctx);
        for (content, expected) in &cases {
            m.write_home(".env", content, 0o600);
            let changes = Changes {
                untrack: Vec::new(),
                add: vec![
                    adding(".testrc", Encryption::File),
                    adding(".env", dotenv_values(&["API_TOKEN"])),
                ],
            };
            let err = apply_files(ctx, &changes, []).unwrap_err();
            assert_eq!(format!("{err:?}"), *expected);
            assert_eq!(err.to_string(), "cannot encrypt the values of '~/.env'");
            assert_eq!(snapshot(m, ctx), before);
            m.assert_clean();
        }
    }
}

/// The kind of item [`an_odd_item_in_entries_or_store_is_refused`] commits.
enum Item {
    File,
    /// A directory with a file inside, since git does not track an empty one.
    Dir,
    /// A symlink, committed with a store file of the same id.
    Link,
    /// An executable file.
    Executable,
}

/// The error [`an_odd_item_in_entries_or_store_is_refused`] expects, with its name or message.
enum Expected {
    FileName(&'static str),
    Layout(&'static str),
}

impl Expected {
    fn matches(&self, err: &Error) -> bool {
        match (self, err) {
            (Self::FileName(name), Error::InvalidEntryFileName(n)) => n == name,
            (Self::Layout(message), Error::InvalidRepoLayout { reason, .. }) => reason == message,
            _ => false,
        }
    }
}

#[test]
fn an_odd_item_in_entries_or_store_is_refused() {
    use Expected::{FileName, Layout};
    const ENTRIES_ITEM: &str = "an item in entries/ is not a regular file";
    const STORE_ITEM: &str = "an item in store/ is not a regular file";
    let cases = [
        ("entries", "README", Item::File, FileName("README")),
        (
            "entries",
            "00FF10A0B0C0.toml",
            Item::File,
            FileName("00FF10A0B0C0.toml"),
        ),
        ("store", "README", Item::File, FileName("README")),
        (
            "entries",
            "000000000099.toml",
            Item::Dir,
            Layout(ENTRIES_ITEM),
        ),
        ("store", "000000000099", Item::Dir, Layout(STORE_ITEM)),
        (
            "entries",
            "000000000099.toml",
            Item::Link,
            Layout(ENTRIES_ITEM),
        ),
        ("store", "000000000099", Item::Link, Layout(STORE_ITEM)),
        (
            "entries",
            "000000000099.toml",
            Item::Executable,
            Layout(ENTRIES_ITEM),
        ),
        (
            "store",
            "000000000099",
            Item::Executable,
            Layout(STORE_ITEM),
        ),
    ];
    for (dir, name, item, expected) in cases {
        let (_remote, a, ctx) = started();
        a.add(&ctx, ".zshrc", b"zsh 1\n", 0o600, new_pass());
        let path = a.repo().join(dir).join(name);
        match item {
            Item::File => std::fs::write(&path, b"odd\n").unwrap(),
            Item::Dir => {
                std::fs::create_dir(&path).unwrap();
                std::fs::write(path.join("inside"), b"odd\n").unwrap();
            }
            Item::Link => symlink("missing", &path).unwrap(),
            Item::Executable => {
                std::fs::write(&path, b"odd\n").unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        a.run_git(&["add", "-A", "entries", "store"]);
        a.run_git(&["commit", "--quiet", "-m", "Add an odd item"]);
        a.write_home(".bashrc", b"b\n", 0o600);

        let check = |result: Result<(), Error>| match result {
            Err(err) => assert!(expected.matches(&err), "{dir}/{name}: {err:?}"),
            Ok(()) => panic!("{dir}/{name}: accepted"),
        };
        check(status(&ctx).map(drop));
        check(tracked_entries(&ctx).map(drop));
        check(list_files(&ctx, &[]).map(drop));
        check(
            add(
                &ctx,
                &mut Session::default(),
                &mut ScriptedPrompts::new([]),
                &home_path(".bashrc"),
            )
            .map(drop),
        );
    }
}

#[test]
fn adding_past_the_limit_on_entries_is_refused_before_any_question() {
    assert_eq!(MAX_ENTRIES, 1000);
    let (remote, a, ctx) = started();
    let commit = remote.commit_top(|remote, top| {
        let added = valid_entries(remote, 1, 1000, &remote.write_blob(b"x"));
        set_entries(remote, top, None, &added);
    });
    point_main_at(&a, &commit);
    a.write_home(".bashrc", b"b\n", 0o600);
    let before = snapshot(&a, &ctx);
    let mut changes = Changes {
        untrack: Vec::new(),
        add: vec![adding(".bashrc", Encryption::File)],
    };
    let err = apply_files(&ctx, &changes, []).unwrap_err();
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
    assert_eq!(snapshot(&a, &ctx), before);
    changes.untrack.push("000000000001".parse().unwrap());
    let cancel = Answer::NewPassphrase(None);
    assert_eq!(apply_files(&ctx, &changes, [cancel]).unwrap(), None);
    assert_eq!(snapshot(&a, &ctx), before);
}

#[test]
fn adding_past_the_limit_on_stores_is_refused_before_the_data_repository_changes() {
    assert_eq!(MAX_STORE_BYTES, 16 * MAX_BLOB_BYTES);
    let (remote, a, ctx) = started();
    let commit = remote.commit_top(|remote, top| {
        let store = remote.write_blob(&vec![0; usize::try_from(MAX_BLOB_BYTES).unwrap()]);
        let added = valid_entries(remote, 1, 16, &store);
        set_entries(remote, top, None, &added);
    });
    point_main_at(&a, &commit);
    a.write_home(".bashrc", b"b\n", 0o600);
    let before = snapshot(&a, &ctx);
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![adding(".bashrc", Encryption::File)],
    };
    let err = apply_files(&ctx, &changes, [new_pass()]).unwrap_err();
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

#[test]
fn adding_a_file_whose_entry_file_would_be_too_large_is_refused_before_any_question() {
    let (_remote, a, ctx) = started();
    let (content, names) = many_variables(3000);
    a.write_home(".env", &content, 0o600);
    let before = snapshot(&a, &ctx);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let changes = Changes {
        untrack: Vec::new(),
        add: vec![adding(".env", dotenv_values(&names))],
    };
    let err = apply_files(&ctx, &changes, []).unwrap_err();
    assert!(
        matches!(err, Error::EntryFileTooLarge { limit } if limit == MAX_TEXT_BYTES),
        "{err}"
    );
    assert_eq!(snapshot(&a, &ctx), before);
    a.assert_clean();
}

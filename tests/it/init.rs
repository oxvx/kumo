use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use kumo::config::{Appearance, Config};
use kumo::data::ATTRIBUTES_CONTENTS;
use kumo::ops::init::name_machine;
use kumo::proc::Running;
use kumo::state::State;
use kumo::sync::Ctx;
use kumo::{Error, Source};

use crate::support::{
    Answer, Machine, RawTreeItem, Remote, new_pass, pass_and_confirm, push_change, run_git,
    sync_plan, test_kdf,
};

/// Commits `files` on `main` of `remote` from a throwaway machine.
fn seed(remote: &Remote, files: &[(&str, &[u8])]) {
    let m = Machine::new("Seed");
    let git = m.clone_remote(remote);
    for (rel, bytes) in files {
        m.write(rel, bytes);
        git.stage(&[rel]).unwrap();
    }
    git.commit("Seed").unwrap().unwrap();
    git.push().unwrap();
}

/// Asserts that a failed first run left nothing in the home directory.
fn assert_nothing_left(m: &Machine) {
    assert!(!m.repo().exists());
    assert_eq!(m.leftover_init_dirs(), 0);
}

#[test]
fn an_empty_remote_is_initialized_and_pushed() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run(&remote);

    let head = a.git().head().unwrap().unwrap();
    assert_eq!(remote.branch_tip("main"), head);
    assert_eq!(a.git().upstream_head().unwrap(), Some(head.clone()));
    assert_eq!(
        a.run_git(&["log", "--format=%B"]).trim_end(),
        "Initialize kumo\n\nMachine: Test A"
    );
    assert_eq!(
        std::fs::read_to_string(a.repo().join("kumo.toml")).unwrap(),
        "format = 1\n"
    );
    assert_eq!(
        std::fs::read_to_string(a.repo().join(".gitattributes")).unwrap(),
        "store/* binary\n"
    );
    a.assert_clean();

    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.base_commit, Some(head));
    assert!(state.recorded.is_empty());
    let config = Config::load(&ctx.paths().config).unwrap().unwrap();
    assert_eq!(config.machine.as_str(), "Test A");
    assert_eq!(config.theme, None);
    assert_eq!(ctx.machine_name().as_str(), "Test A");
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&a.repo()), 0o700);
    for file in [&ctx.paths().config, &ctx.paths().state] {
        assert_eq!(mode(file), 0o600, "{}", file.display());
    }
    assert_eq!(a.leftover_init_dirs(), 0);
}

#[test]
fn the_first_run_stores_the_theme_it_was_given() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run_with_theme(&remote, Appearance::Dark);
    let config = Config::load(&ctx.paths().config).unwrap().unwrap();
    assert_eq!(config.machine.as_str(), "Test A");
    assert_eq!(config.theme, Some(Appearance::Dark));

    let b = Machine::new("Test B");
    let ctx = b.first_run_with_theme(&remote, Appearance::Terminal);
    let config = Config::load(&ctx.paths().config).unwrap().unwrap();
    assert_eq!(config.theme, Some(Appearance::Terminal));
}

#[test]
fn the_first_run_keeps_the_lock() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run(&remote);
    assert!(matches!(
        Ctx::open(&a.env, test_kdf(), &Running::default()),
        Err(Error::Locked { .. })
    ));
    drop(ctx);
    let ctx = a.reopen().unwrap();
    assert_eq!(ctx.machine_name().as_str(), "Test A");
}

#[test]
fn an_existing_data_repository_is_used_as_it_is() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    drop(a.first_run(&remote));
    let b = Machine::new("Test B");
    let ctx = b.first_run(&remote);
    let head = a.git().head().unwrap();
    assert_eq!(b.git().head().unwrap(), head);
    let state = State {
        base_commit: head,
        ..State::default()
    };
    assert_eq!(State::load(&ctx.paths().state).unwrap(), state);
    assert_eq!(ctx.machine_name().as_str(), "Test B");
    b.assert_clean();

    let bare = Remote::new();
    seed(
        &bare,
        &[
            ("kumo.toml", b"# kept\nformat = 1\n"),
            (".gitattributes", ATTRIBUTES_CONTENTS.as_bytes()),
        ],
    );
    let c = Machine::new("Test C");
    drop(c.first_run(&bare));
    assert_eq!(
        std::fs::read(c.repo().join("kumo.toml")).unwrap(),
        b"# kept\nformat = 1\n"
    );
    assert_eq!(c.git().head().unwrap(), Some(bare.branch_tip("main")));
    c.assert_clean();
}

#[test]
fn remotes_that_fail_the_checks_of_a_data_repository_are_refused() {
    let manifest: (&str, &[u8]) = ("kumo.toml", b"format = 1\n");
    let attributes: (&str, &[u8]) = (".gitattributes", ATTRIBUTES_CONTENTS.as_bytes());
    let other_file = Remote::new();
    seed(&other_file, &[manifest, attributes, ("README", b"hello\n")]);
    let no_attributes = Remote::new();
    seed(&no_attributes, &[manifest]);
    let other_attributes = Remote::new();
    seed(
        &other_attributes,
        &[manifest, (".gitattributes", b"* text\n")],
    );

    let m = Machine::new("Test A");
    let refused = m.try_first_run(&other_file).err();
    assert!(
        matches!(
            &refused,
            Some(Error::UnexpectedTopLevel { name, from: Source::Remote }) if name == "README"
        ),
        "{refused:?}"
    );
    assert_nothing_left(&m);
    for remote in [&no_attributes, &other_attributes] {
        let refused = m.try_first_run(remote).err();
        assert!(
            matches!(
                refused,
                Some(Error::InvalidAttributes {
                    from: Source::Remote
                })
            ),
            "{refused:?}"
        );
        assert_nothing_left(&m);
    }
}

#[test]
fn a_remote_is_checked_before_any_file_is_checked_out() {
    let remote = Remote::new();
    seed(
        &remote,
        &[
            ("kumo.toml", b"format = 1\n"),
            (".gitattributes", b"* filter=evil\n"),
        ],
    );
    let mut m = Machine::new("Test A");
    let marker = m.home().join("smudged");
    m.add_git_config(
        "filter.evil.smudge",
        &format!("touch '{}'; cat", marker.display()),
    );

    m.clone_remote(&remote);
    assert!(marker.exists(), "the smudge filter did not run");
    std::fs::remove_dir_all(m.repo()).unwrap();
    std::fs::remove_file(&marker).unwrap();

    let refused = m.try_first_run(&remote).err();
    assert!(
        matches!(
            refused,
            Some(Error::InvalidAttributes {
                from: Source::Remote
            })
        ),
        "{refused:?}"
    );
    assert_nothing_left(&m);
    assert!(!marker.exists());
}

#[test]
fn a_remote_with_a_name_twice_in_a_tree_is_refused_by_the_clone() {
    let remote = Remote::new();
    seed(
        &remote,
        &[
            ("kumo.toml", b"format = 1\n"),
            (".gitattributes", ATTRIBUTES_CONTENTS.as_bytes()),
        ],
    );
    remote.commit_top(|remote, top| {
        let other = remote.write_blob(b"* filter=evil\n");
        top.push(RawTreeItem::new("100644", &other, ".gitattributes"));
    });
    let m = Machine::new("Test A");
    let refused = m.try_first_run(&remote).err();
    assert!(
        matches!(
            &refused,
            Some(Error::Git {
                command: "clone",
                stderr,
                ..
            }) if stderr.contains("fsck error")
        ),
        "{refused:?}"
    );
    assert_nothing_left(&m);
}

#[test]
fn remotes_that_are_not_data_repositories_are_refused() {
    let other_project = Remote::new();
    seed(
        &other_project,
        &[("README", b"hello\n"), ("main.c", b"int main;\n")],
    );
    let newer = Remote::new();
    seed(&newer, &[("kumo.toml", b"format = 99\n")]);
    let unknown = Remote::new();
    seed(&unknown, &[("kumo.toml", b"format = 1\nextra = 1\n")]);
    let directory = Remote::new();
    seed(&directory, &[("kumo.toml/x", b"format = 1\n")]);

    let m = Machine::new("Test A");
    for remote in [&other_project, &directory] {
        assert!(matches!(m.try_first_run(remote), Err(Error::NotADataRepo)));
        assert_nothing_left(&m);
    }
    assert!(matches!(
        m.try_first_run(&newer),
        Err(Error::UnsupportedFormat { found: 99 })
    ));
    assert_nothing_left(&m);
    assert!(matches!(
        m.try_first_run(&unknown),
        Err(Error::Parse { .. })
    ));
    assert_nothing_left(&m);
}

/// A remote as a host makes it with a README, a license and a `.gitignore`, which ignores every
/// file. The README has been edited once.
fn new_repository() -> Remote {
    let remote = Remote::new();
    seed(
        &remote,
        &[
            ("README.md", b"# data\n"),
            ("LICENSE", b"MIT\n"),
            (".gitignore", b"*\n"),
        ],
    );
    seed(&remote, &[("README.md", b"# my data\n")]);
    remote
}

const NEW_REPOSITORY_FILES: &[&str] = &[".gitignore", "LICENSE", "README.md"];

#[test]
fn the_files_of_a_new_repository_are_removed_in_one_commit() {
    let remote = new_repository();
    let before = remote.branch_tip("main");
    let a = Machine::new("Test A");
    let agree = Answer::RemoveFiles(NEW_REPOSITORY_FILES, true);
    let ctx = a
        .answered_first_run(remote.url(), &Running::default(), [agree])
        .unwrap()
        .unwrap();

    let head = a.git().head().unwrap().unwrap();
    assert_eq!(remote.branch_tip("main"), head);
    assert_eq!(
        remote.run_git(&["rev-parse", "main^"]).trim_end(),
        before.as_str()
    );
    assert_eq!(
        remote.run_git(&["log", "-1", "--format=%B"]).trim_end(),
        "Initialize kumo\n\nMachine: Test A"
    );
    assert_eq!(
        remote.run_git(&["ls-tree", "--name-only", "main"]),
        ".gitattributes\nkumo.toml\n"
    );
    assert_eq!(remote.show(&before, "README.md"), b"# my data\n");
    a.assert_clean();
    for file in NEW_REPOSITORY_FILES {
        assert!(!a.repo().join(file).exists(), "{file}");
    }
    let state = State::load(&ctx.paths().state).unwrap();
    assert_eq!(state.base_commit, Some(head));

    let b = Machine::new("Test B");
    let b_ctx = b.first_run(&remote);
    b.assert_clean();
    a.add(&ctx, ".zshrc", b"z\n", 0o600, new_pass());
    sync_plan(&ctx, pass_and_confirm());
    sync_plan(&b_ctx, pass_and_confirm());
    assert_eq!(b.read_home(".zshrc").unwrap(), b"z\n");
}

#[test]
fn declining_to_remove_the_files_changes_nothing() {
    let remote = new_repository();
    let before = remote.run_git(&["for-each-ref"]);
    let m = Machine::new("Test A");
    let decline = Answer::RemoveFiles(NEW_REPOSITORY_FILES, false);
    let result = m.answered_first_run(remote.url(), &Running::default(), [decline]);
    assert!(matches!(result, Ok(None)), "{result:?}");
    assert_nothing_left(&m);
    assert_eq!(remote.run_git(&["for-each-ref"]), before);
}

#[test]
fn a_new_repository_that_changes_during_the_question_is_not_overwritten() {
    let remote = new_repository();
    let url = remote.url().to_owned();
    let m = Machine::new("Test A");
    let edited = Answer::RemoveAfter(Box::new(move || {
        push_change(&url, |work| {
            std::fs::write(work.join("README.md"), "edited\n").unwrap();
        });
    }));
    let result = m.answered_first_run(remote.url(), &Running::default(), [edited]);
    assert!(matches!(result, Err(Error::PushRejected)), "{result:?}");
    assert_nothing_left(&m);
    assert_eq!(
        remote.show(&remote.branch_tip("main"), "README.md"),
        b"edited\n"
    );

    let agree = Answer::RemoveFiles(NEW_REPOSITORY_FILES, true);
    let again = m.answered_first_run(remote.url(), &Running::default(), [agree]);
    assert!(matches!(again, Ok(Some(_))), "{again:?}");
}

#[test]
fn a_new_repository_may_have_a_default_branch_of_another_name() {
    let remote = new_repository();
    remote.run_git(&["branch", "-m", "main", "trunk"]);
    let agree = Answer::RemoveFiles(NEW_REPOSITORY_FILES, true);
    let result =
        Machine::new("Test A").answered_first_run(remote.url(), &Running::default(), [agree]);
    assert!(matches!(result, Ok(Some(_))), "{result:?}");
    assert_eq!(
        remote.run_git(&["for-each-ref", "--format=%(refname)"]),
        "refs/heads/trunk\n"
    );
    assert_eq!(
        remote.run_git(&["ls-tree", "--name-only", "trunk"]),
        ".gitattributes\nkumo.toml\n"
    );
}

#[test]
fn a_remote_with_only_tags_is_set_up_and_keeps_them() {
    let remote = new_repository();
    let tip = remote.branch_tip("main");
    remote.run_git(&["tag", "v1", "main"]);
    remote.run_git(&["update-ref", "-d", "refs/heads/main"]);
    let result = Machine::new("Test A").answered_first_run(remote.url(), &Running::default(), []);
    assert!(matches!(result, Ok(Some(_))), "{result:?}");
    assert_eq!(
        remote.run_git(&["rev-parse", "v1"]).trim_end(),
        tip.as_str()
    );
    assert_eq!(
        remote.run_git(&["rev-list", "--count", "main"]).trim_end(),
        "1"
    );
}

#[test]
fn every_file_a_host_adds_to_a_new_repository_can_be_removed() {
    const FILES: &[&str] = &[
        ".gitignore",
        "LICENSE",
        "LICENSE.md",
        "LICENSE.txt",
        "README",
        "README.md",
    ];
    let remote = Remote::new();
    let contents: Vec<(&str, &[u8])> = FILES.iter().map(|&file| (file, &b"x\n"[..])).collect();
    seed(&remote, &contents);
    let agree = Answer::RemoveFiles(FILES, true);
    let result =
        Machine::new("Test A").answered_first_run(remote.url(), &Running::default(), [agree]);
    assert!(matches!(result, Ok(Some(_))), "{result:?}");
    assert_eq!(
        remote.run_git(&["ls-tree", "--name-only", "main"]),
        ".gitattributes\nkumo.toml\n"
    );
}

/// Repositories that have more than the files of a new one, now or earlier.
#[test]
fn a_repository_with_other_files_is_refused_without_a_question() {
    let remote_with = |change: &dyn Fn(&Remote)| {
        let remote = new_repository();
        change(&remote);
        remote
    };
    let with_item = |mode: &'static str, name: &'static str| {
        remote_with(&|remote| {
            remote.commit_top(|remote, top| {
                let id = match mode {
                    "40000" => {
                        let blob = remote.write_blob(b"x\n");
                        remote.write_tree(&[RawTreeItem::new("100644", &blob, "x")])
                    }
                    "160000" => remote.branch_tip("main").as_str().to_owned(),
                    _ => remote.write_blob(b"x"),
                };
                top.push(RawTreeItem::new(mode, &id, name));
            });
        })
    };
    let once_had = |file: &'static str| {
        remote_with(&|remote| {
            let tip = remote.branch_tip("main");
            seed(remote, &[(file, b"format = 1\n")]);
            let tree = remote.run_git(&["rev-parse", &format!("{tip}^{{tree}}")]);
            remote.commit_tree(tree.trim_end());
        })
    };
    let cases = [
        ("another file", with_item("100644", "main.c")),
        ("another case", with_item("100644", "readme.md")),
        ("a script", with_item("100644", "README.sh")),
        ("an executable file", with_item("100755", "README")),
        ("a symlink", with_item("120000", "README")),
        ("a folder", with_item("40000", "README")),
        ("a submodule", with_item("160000", "README")),
        (
            "no files",
            remote_with(&|remote| {
                let tree = remote.write_tree(&[]);
                remote.commit_tree(&tree);
            }),
        ),
        (
            "another branch",
            remote_with(&|remote| {
                remote.run_git(&["branch", "other", "main"]);
            }),
        ),
        (
            "a branch named HEAD",
            remote_with(&|remote| {
                remote.run_git(&["update-ref", "refs/heads/HEAD", "main"]);
            }),
        ),
        (
            "a tag",
            remote_with(&|remote| {
                remote.run_git(&["tag", "v1", "main"]);
            }),
        ),
        ("another file earlier", once_had("src/main.c")),
        ("a folder earlier", once_had("README/main.c")),
        ("kumo data earlier", once_had("kumo.toml")),
        (
            "another file on a merged branch",
            remote_with(&|remote| {
                let base = remote.branch_tip("main");
                let tree = remote.run_git(&["rev-parse", "main^{tree}"]);
                seed(remote, &[("main.c", b"int main;\n")]);
                let side = remote.branch_tip("main");
                remote.commit_tree_on(&[&base, &side], tree.trim_end());
            }),
        ),
    ];
    let m = Machine::new("Test A");
    for (case, remote) in cases {
        let result = m.answered_first_run(remote.url(), &Running::default(), []);
        assert!(
            matches!(result, Err(Error::NotADataRepo)),
            "{case}: {result:?}"
        );
        assert_nothing_left(&m);
    }
}

#[test]
fn an_empty_default_branch_beside_other_branches_is_refused() {
    let remote = Remote::new();
    let seed = Machine::new("Seed");
    let git = seed.clone_remote(&remote);
    seed.write("kumo.toml", b"format = 1\n");
    git.stage(&["kumo.toml"]).unwrap();
    git.commit("Seed").unwrap();
    seed.run_git(&["push", "--quiet", "origin", "HEAD:refs/heads/other"]);

    let m = Machine::new("Test A");
    assert!(matches!(m.try_first_run(&remote), Err(Error::NotADataRepo)));
    assert_nothing_left(&m);
}

#[test]
fn an_http_url_with_credentials_is_refused_before_anything_is_made() {
    let m = Machine::new("Test A");
    for url in [
        "https://me:token@example.invalid/me/.kumo.git",
        "https://token@example.invalid/me/.kumo.git",
    ] {
        let result = m.try_first_run_url(url, None);
        assert!(matches!(result, Err(Error::CredentialsInUrl)), "{url}");
        assert_nothing_left(&m);
    }
}

#[test]
fn a_detached_remote_head_is_refused() {
    let remote = Remote::new();
    seed(&remote, &[("kumo.toml", b"format = 1\n")]);
    let first = remote.branch_tip("main");
    seed(&remote, &[("kumo.toml", b"format = 1\n# second\n")]);
    remote.run_git(&["update-ref", "--no-deref", "HEAD", first.as_str()]);

    let m = Machine::new("Test A");
    assert!(matches!(
        m.try_first_run(&remote),
        Err(Error::RemoteDetachedHead)
    ));
    assert_nothing_left(&m);
}

#[test]
fn a_rejected_push_leaves_nothing() {
    let remote = Remote::new();
    remote.reject_pushes();
    let m = Machine::new("Test A");
    assert!(matches!(
        m.try_first_run(&remote),
        Err(Error::PushRefused { .. })
    ));
    assert_nothing_left(&m);
    assert_eq!(remote.run_git(&["for-each-ref"]), "");
}

#[test]
fn a_missing_identity_leaves_nothing() {
    let remote = Remote::new();
    let m = Machine::without_identity("Test A");
    assert!(matches!(
        m.try_first_run(&remote),
        Err(Error::GitIdentityMissing)
    ));
    assert_nothing_left(&m);
}

#[test]
fn an_existing_data_repository_directory_is_never_replaced() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    std::fs::create_dir(m.repo()).unwrap();
    assert!(matches!(
        m.try_first_run(&remote),
        Err(Error::DataRepoExists { .. })
    ));
    assert!(m.repo().is_dir());
    assert_eq!(std::fs::read_dir(m.repo()).unwrap().count(), 0);
    assert_eq!(m.leftover_init_dirs(), 0);
}

#[test]
fn a_bad_url_leaves_nothing() {
    let m = Machine::new("Test A");
    let missing = m.home().join("missing.git");
    let Err(err) = m.try_first_run_url(missing.to_str().unwrap(), None) else {
        panic!("the first run succeeded");
    };
    assert!(
        matches!(
            err,
            Error::Git {
                command: "clone",
                ..
            }
        ),
        "{err}"
    );
    assert_nothing_left(&m);
}

#[test]
fn a_stopped_first_run_clones_nothing_and_leaves_nothing() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    let running = Running::default();
    running.stop();
    let result = m.answered_first_run(remote.url(), &running, []);
    assert!(matches!(result, Err(Error::Quitting)));
    assert_nothing_left(&m);
}

#[test]
fn a_clone_stopped_halfway_leaves_nothing() {
    let mut m = Machine::new("Test A");
    let marks = tempfile::tempdir().unwrap();
    let pid_file = marks.path().join("ssh-pid");
    // An ssh that never answers: the clone waits for it until it is stopped.
    let ssh = format!(
        "echo $$ > '{0}.tmp' && mv '{0}.tmp' '{0}'; sleep 30; exit 1; :",
        pid_file.display()
    );
    m.env.git_env.extend(
        [
            ("GIT_SSH_COMMAND", ssh.as_str()),
            ("GIT_SSH_VARIANT", "simple"),
        ]
        .map(|(key, value)| (key.into(), value.into())),
    );
    let running = Running::default();
    let result = std::thread::scope(|scope| {
        let cloning =
            scope.spawn(|| m.answered_first_run("ssh://example.invalid/data.git", &running, []));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !pid_file.exists() {
            assert!(Instant::now() < deadline, "the clone never reached ssh");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(m.leftover_init_dirs(), 1);
        running.stop();
        cloning.join().unwrap()
    });
    assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    assert_nothing_left(&m);
}

#[test]
fn open_never_creates_the_data_repository() {
    let m = Machine::new("Test A");
    assert!(matches!(
        Ctx::open(&m.env, test_kdf(), &Running::default()),
        Err(Error::LocalNotADataRepo)
    ));
    assert!(!m.repo().exists());

    std::fs::create_dir(m.repo()).unwrap();
    std::fs::write(m.repo().join("kumo.toml"), "format = 1\n").unwrap();
    for refused in [
        Ctx::open(&m.env, test_kdf(), &Running::default()).map(drop),
        name_machine(&m.env, "Test A".parse().unwrap()),
    ] {
        assert!(
            matches!(refused, Err(Error::LocalNotADataRepo)),
            "{refused:?}"
        );
    }
    assert!(!m.repo().join(".git").exists());
    std::fs::remove_dir_all(m.repo()).unwrap();

    run_git(m.home(), &m.env.git_env, &["init", "--quiet", ".kumo"]);
    let before = std::fs::read_dir(m.repo().join(".git")).unwrap().count();
    assert!(matches!(
        Ctx::open(&m.env, test_kdf(), &Running::default()),
        Err(Error::LocalNotADataRepo)
    ));
    assert!(matches!(
        name_machine(&m.env, "Test A".parse().unwrap()),
        Err(Error::LocalNotADataRepo)
    ));
    assert!(!m.repo().join(".git/kumo").exists());
    assert_eq!(
        std::fs::read_dir(m.repo().join(".git")).unwrap().count(),
        before
    );
}

#[test]
fn open_needs_a_machine_name_and_a_supported_format() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let paths = a.first_run(&remote).paths().clone();

    std::fs::write(a.repo().join("kumo.toml"), "format = 99\n").unwrap();
    assert!(matches!(
        a.reopen(),
        Err(Error::UnsupportedFormat { found: 99 })
    ));
    std::fs::write(a.repo().join("kumo.toml"), "format = 1\n").unwrap();

    std::fs::remove_file(&paths.config).unwrap();
    assert!(matches!(a.reopen(), Err(Error::MachineNotSet)));
    a.rename("Renamed").unwrap();
    let ctx = a.reopen().unwrap();
    assert_eq!(ctx.machine_name().as_str(), "Renamed");
    assert!(matches!(
        name_machine(&a.env, "Other".parse().unwrap()),
        Err(Error::Locked { .. })
    ));
    drop(ctx);
    assert_eq!(a.reopen().unwrap().machine_name().as_str(), "Renamed");
}

#[test]
fn open_refuses_a_git_operation_before_the_config_and_the_format() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let paths = a.first_run(&remote).paths().clone();
    let head = a.git().head().unwrap().unwrap();
    std::fs::write(a.repo().join(".git/CHERRY_PICK_HEAD"), format!("{head}\n")).unwrap();
    std::fs::write(a.repo().join("kumo.toml"), "format = 99\n").unwrap();
    std::fs::remove_file(&paths.config).unwrap();
    assert!(matches!(
        a.reopen(),
        Err(Error::OperationInProgress("cherry-pick"))
    ));
}

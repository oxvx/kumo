use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use kumo::Error;
use kumo::data::KUMO_PATHS;
use kumo::git::{
    CommitId, Divergence, Fetched, Git, ItemKind, ItemMode, MAX_BLOB_BYTES, MergeOutcome, ObjectId,
};
use kumo::proc::Running;
use tempfile::TempDir;

use crate::support::{Machine, Remote, run_git, write_script};

/// Writes, stages and commits one file.
fn commit_file(machine: &Machine, git: &Git, rel: &str, bytes: &[u8], message: &str) -> CommitId {
    machine.write(rel, bytes);
    git.stage(&[rel]).unwrap();
    git.commit(message).unwrap().unwrap()
}

/// Two machines that cloned the same remote.
struct Pair {
    a: Machine,
    a_git: Git,
    b: Machine,
    b_git: Git,
}

/// A remote holding one commit by A, cloned by A and B.
fn shared(remote: &Remote) -> Pair {
    let a = Machine::new("Test A");
    let a_git = a.clone_remote(remote);
    commit_file(&a, &a_git, "base", b"base\n", "Base");
    a_git.push().unwrap();
    let b = Machine::new("Test B");
    let b_git = b.clone_remote(remote);
    Pair { a, a_git, b, b_git }
}

#[test]
fn an_empty_remote_clones_onto_its_unborn_branch() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    assert_eq!(git.head().unwrap(), None);
    assert_eq!(git.branch().unwrap(), "main");
    assert_eq!(git.upstream_head().unwrap(), None);
    a.assert_clean();
}

#[test]
fn a_clone_fills_the_work_tree_only_when_checked_out() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let a_git = a.clone_remote(&remote);
    let id = commit_file(&a, &a_git, "kumo.toml", b"format = 1\n", "First");
    a_git.push().unwrap();

    let b = Machine::new("Test B");
    std::fs::create_dir(b.env.paths().root).unwrap();
    let git =
        Git::clone_repo(remote.url(), &b.repo(), &b.env.git_env, &Running::default()).unwrap();
    assert_eq!(git.head().unwrap(), Some(id.clone()));
    assert!(!b.repo().join("kumo.toml").exists());
    git.check_out(&id).unwrap();
    assert_eq!(
        std::fs::read(b.repo().join("kumo.toml")).unwrap(),
        b"format = 1\n"
    );
    b.assert_clean();
}

#[test]
fn committing_with_nothing_staged_makes_no_commit() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    assert_eq!(git.commit("Empty").unwrap(), None);

    let id = commit_file(&a, &git, "a", b"1\n", "First");
    assert_eq!(git.head().unwrap(), Some(id.clone()));

    a.write("a", b"1\n");
    git.stage(&["a"]).unwrap();
    assert_eq!(git.commit("Same").unwrap(), None);
    assert_eq!(git.head().unwrap(), Some(id));
}

#[test]
fn commits_keep_the_message_and_use_the_configured_author() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    commit_file(&a, &git, "a", b"1\n", "Add file\n\nMachine: Test A");
    assert_eq!(
        a.run_git(&["log", "-1", "--format=%B"]).trim_end(),
        "Add file\n\nMachine: Test A"
    );
    assert_eq!(
        a.run_git(&["log", "-1", "--format=%an <%ae>|%cn <%ce>"])
            .trim_end(),
        "Test A <test.a@example.com>|Test A <test.a@example.com>"
    );
}

#[test]
fn pushed_commits_reach_another_machine() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let a_git = a.clone_remote(&remote);
    let b = Machine::new("Test B");
    let b_git = b.clone_remote(&remote);

    let first = commit_file(&a, &a_git, "a", b"1\n", "First");
    a_git.push().unwrap();
    assert_eq!(remote.branch_tip("main"), first);

    b_git.fetch().unwrap();
    assert_eq!(b_git.upstream_head().unwrap(), Some(first.clone()));
    assert_eq!(b_git.merge(&first, "Merge").unwrap(), MergeOutcome::Merged);
    assert_eq!(b_git.head().unwrap(), Some(first));
    assert_eq!(std::fs::read(b.repo().join("a")).unwrap(), b"1\n");

    let second = commit_file(&a, &a_git, "a", b"2\n", "Second");
    a_git.push().unwrap();
    b_git.fetch().unwrap();
    assert_eq!(b_git.upstream_head().unwrap(), Some(second));
}

#[test]
fn a_fetch_drops_branches_the_remote_lost_whatever_the_config_and_keeps_the_rest() {
    let configs: [&[&[&str]]; 3] = [
        &[],
        &[&[
            "config",
            "remote.origin.fetch",
            "+refs/heads/main:refs/remotes/origin/main",
        ]],
        &[
            &[
                "config",
                "remote.origin.fetch",
                "+refs/heads/*:refs/heads/*",
            ],
            &["config", "fetch.pruneTags", "true"],
            &["config", "remote.origin.tagOpt", "--tags"],
        ],
    ];
    for config in configs {
        let remote = Remote::new();
        let Pair { b, b_git, .. } = shared(&remote);
        b.run_git(&["branch", "side"]);
        b.run_git(&["tag", "mine"]);
        for args in config {
            b.run_git(args);
        }
        let local = || b.run_git(&["for-each-ref", "refs/heads", "refs/tags"]);
        let before = local();

        // `main/x` cannot exist beside `main`.
        remote.run_git(&["branch", "-m", "main", "moved"]);
        remote.run_git(&["branch", "main/x", "moved"]);
        remote.run_git(&["tag", "theirs", "moved"]);
        match b_git.fetch() {
            Err(Error::RemoteBranchMissing { branch, others }) => {
                assert_eq!(branch, "main");
                assert_eq!(others, ["main/x", "moved"], "{config:?}");
            }
            other => panic!("{config:?}: {other:?}"),
        }
        assert_eq!(b_git.upstream_head().unwrap(), None, "{config:?}");
        assert_eq!(local(), before, "{config:?}");
    }
}

#[test]
fn a_fetch_keeps_the_upstream_fetched_before_when_the_remote_no_longer_has_it() {
    let remote = Remote::new();
    let Pair { b, b_git, .. } = shared(&remote);
    let fetched = b_git.upstream_head().unwrap();
    assert!(fetched.is_some());
    let assert_kept = || assert_eq!(b_git.upstream_head().unwrap(), fetched);
    assert_eq!(b_git.fetch().unwrap(), Fetched::Branch);

    // git deletes `origin/main` before it refuses the commit, whose author line has no date.
    remote.run_git(&["branch", "-m", "main", "trunk"]);
    let tree = remote.run_git(&["rev-parse", "trunk^{tree}"]);
    let malformed = format!("tree {tree}author A <a@example.com>\ncommitter A <a@example.com>\n\n");
    let file = remote.path().join("malformed");
    std::fs::write(&file, malformed).unwrap();
    let hash = ["hash-object", "-t", "commit", "-w", "--literally"];
    let commit = remote.run_git(&[&hash[..], &[file.to_str().unwrap()]].concat());
    let commit = commit.trim_end();
    remote.run_git(&["update-ref", "refs/heads/trunk", commit]);
    assert!(matches!(b_git.fetch(), Err(Error::Git { .. })));
    assert_kept();

    remote.run_git(&["update-ref", "-d", "refs/heads/trunk"]);
    for _ in 0..2 {
        assert_eq!(b_git.fetch().unwrap(), Fetched::NoBranches);
        assert_kept();
    }

    b.run_git(&["remote", "set-url", "origin", "/nonexistent/remote.git"]);
    assert!(matches!(b_git.fetch(), Err(Error::Git { .. })));
    assert_kept();
}

#[test]
fn a_remote_branch_whose_name_differs_only_in_case_is_another_branch() {
    let remote = Remote::new();
    let p = shared(&remote);
    remote.run_git(&["branch", "-m", "main", "moved"]);
    remote.run_git(&["branch", "-m", "moved", "Main"]);
    match p.b_git.fetch() {
        Err(Error::RemoteBranchMissing { others, .. }) => assert_eq!(others, ["Main"]),
        other => panic!("{other:?}"),
    }
}

#[test]
fn tree_sizes_are_read_for_each_rev() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    let id = commit_file(&a, &git, "store/x", b"12345", "Store");
    let revs = [
        format!("{id}:store"),
        format!("{id}^{{tree}}"),
        format!("{id}:store/x"),
        format!("{id}:missing"),
    ];
    let listed = a.run_git(&["cat-file", "-s", &revs[0]]);
    let sizes = git.tree_sizes(&revs).unwrap();
    assert_eq!(sizes[0], Some(listed.trim_end().parse().unwrap()));
    assert!(sizes[1].is_some(), "{sizes:?}");
    assert_eq!(sizes[2..], [None, None]);
    assert_eq!(git.tree_sizes(&[]).unwrap(), []);
}

#[test]
fn divergence_counts_both_sides() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "a1", b"1\n", "A1");
    commit_file(&p.a, &p.a_git, "a2", b"1\n", "A2");

    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    assert_eq!(
        p.a_git.divergence(&theirs).unwrap(),
        Divergence {
            ahead: 2,
            behind: 1
        }
    );
}

#[test]
fn a_clean_merge_of_divergent_history_commits_with_the_message() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "a", b"1\n", "A1");

    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    let message = "Merge\n\nMachine: Test A";
    assert_eq!(
        p.a_git.merge(&theirs, message).unwrap(),
        MergeOutcome::Merged
    );
    let parents = p.a.run_git(&["log", "-1", "--format=%P"]);
    assert_eq!(parents.split_whitespace().count(), 2);
    assert_eq!(
        p.a.run_git(&["log", "-1", "--format=%B"]).trim_end(),
        message
    );
    assert!(p.a.repo().join("b").exists());
}

#[test]
fn a_conflicting_merge_can_be_aborted() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "base", b"theirs\n", "B1");
    p.b_git.push().unwrap();
    let mine = commit_file(&p.a, &p.a_git, "base", b"mine\n", "A1");

    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    assert_eq!(
        p.a_git.merge(&theirs, "Merge").unwrap(),
        MergeOutcome::Conflicted
    );
    assert_eq!(p.a_git.operation_in_progress().unwrap(), Some("merge"));

    p.a_git.merge_abort().unwrap();
    assert_eq!(p.a_git.operation_in_progress().unwrap(), None);
    assert_eq!(p.a_git.head().unwrap(), Some(mine));
    assert_eq!(std::fs::read(p.a.repo().join("base")).unwrap(), b"mine\n");
    p.a.assert_clean();
}

/// A at a commit of its own and B's commit fetched, so that merging needs a merge commit.
fn diverged(remote: &Remote, b_bytes: &[u8], a_bytes: &[u8]) -> (Pair, CommitId, CommitId) {
    let p = shared(remote);
    commit_file(&p.b, &p.b_git, "base", b_bytes, "B1");
    p.b_git.push().unwrap();
    let mine = commit_file(&p.a, &p.a_git, "a", a_bytes, "A1");
    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    (p, mine, theirs)
}

#[test]
fn a_merge_without_commit_is_committed_even_with_the_tree_of_head() {
    let remote = Remote::new();
    let (p, mine, theirs) = diverged(&remote, b"theirs\n", b"a\n");
    assert_eq!(
        p.a_git.merge_no_commit(&theirs).unwrap(),
        MergeOutcome::Merged
    );
    assert_eq!(p.a_git.merge_head().unwrap(), Some(theirs.clone()));
    assert_eq!(p.a_git.head().unwrap(), Some(mine.clone()));

    p.a_git.checkout_paths(&mine, &["base"]).unwrap();
    let merge = p.a_git.commit_merge("Merge").unwrap();
    assert_eq!(p.a_git.merge_head().unwrap(), None);
    assert_eq!(
        p.a.run_git(&["rev-parse", "HEAD^1", "HEAD^2"]),
        format!("{mine}\n{theirs}\n")
    );
    assert_eq!(p.a.changed_paths(&mine, &merge), Vec::<String>::new());
    p.a.assert_clean();
}

#[test]
fn conflicts_are_resolved_by_taking_or_removing_paths() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "base", b"theirs\n", "B1");
    commit_file(&p.b, &p.b_git, "gone", b"theirs\n", "B2");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "base", b"mine\n", "A1");
    commit_file(&p.a, &p.a_git, "gone", b"mine\n", "A2");
    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();

    assert_eq!(
        p.a_git.merge_no_commit(&theirs).unwrap(),
        MergeOutcome::Conflicted
    );
    assert!(p.a_git.has_unmerged_paths().unwrap());
    p.a_git.checkout_paths(&theirs, &["base"]).unwrap();
    p.a_git.remove_paths(&["gone", "missing"]).unwrap();
    assert!(!p.a_git.has_unmerged_paths().unwrap());
    p.a_git.commit_merge("Merge").unwrap();
    assert_eq!(read(&p.a, "base"), b"theirs\n");
    assert!(!p.a.repo().join("gone").exists());
    p.a.assert_clean();
}

#[test]
fn a_repository_rerere_setting_does_not_resolve_conflicts() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "base", b"theirs\n", "B1");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "base", b"mine\n", "A1");
    p.a.run_git(&["config", "rerere.enabled", "true"]);
    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();

    assert_eq!(
        p.a_git.merge_no_commit(&theirs).unwrap(),
        MergeOutcome::Conflicted
    );
    p.a_git.checkout_paths(&theirs, &["base"]).unwrap();
    p.a_git.commit_merge("Merge").unwrap();
    assert!(!p.a.repo().join(".git/rr-cache").exists());
}

/// Commits a file on a new branch `side` of A and checks A's branch out again; returns the commit.
fn side_branch(p: &Pair) -> CommitId {
    p.a.run_git(&["checkout", "--quiet", "-b", "side"]);
    let side = commit_file(&p.a, &p.a_git, "side", b"side\n", "Side");
    p.a.run_git(&["checkout", "--quiet", "-"]);
    side
}

#[test]
fn merges_refuse_an_operation_in_progress() {
    let remote = Remote::new();
    let (p, mine, theirs) = diverged(&remote, b"theirs\n", b"a\n");
    let side = side_branch(&p);
    p.a.run_git(&["merge", "--quiet", "--no-commit", "--no-ff", "side"]);
    assert!(matches!(
        p.a_git.merge(&theirs, "Merge"),
        Err(Error::OperationInProgress("merge"))
    ));
    assert!(matches!(
        p.a_git.merge_no_commit(&theirs),
        Err(Error::OperationInProgress("merge"))
    ));
    assert_eq!(p.a_git.merge_head().unwrap(), Some(side));
    assert_eq!(p.a_git.head().unwrap(), Some(mine));
}

/// Git on A's data repository whose `git` first starts merging `side` the way the user would,
/// whenever kumo runs a merge, then runs kumo's command.
fn racing_git(p: &Pair) -> Git {
    let real = run_git(p.a.home(), &p.a.env.git_env, &["--exec-path"]);
    let real = format!("{}/git", String::from_utf8(real).unwrap().trim_end());
    let dir = p.a.home().join("racing-bin");
    std::fs::create_dir(&dir).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\" no-renames \"*) \
         '{real}' -C '{repo}' merge --quiet --no-commit --no-ff side >/dev/null 2>&1 ;; esac\n\
         exec '{real}' \"$@\"\n",
        repo = p.a.repo().display(),
    );
    let wrapper = dir.join("git");
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let mut env = p.a.env.git_env.clone();
    env.push(("PATH".into(), path.into()));
    Git::new(&p.a.repo(), &env)
}

#[test]
fn a_merge_started_by_the_user_just_before_kumos_is_not_taken_for_kumos() {
    let remote = Remote::new();
    let (p, _, theirs) = diverged(&remote, b"theirs\n", b"a\n");
    let side = side_branch(&p);
    let git = racing_git(&p);
    assert!(matches!(
        git.merge(&theirs, "Merge"),
        Err(Error::OperationInProgress("merge"))
    ));
    assert_eq!(p.a_git.merge_head().unwrap(), Some(side.clone()));

    p.a_git.merge_abort().unwrap();
    assert!(matches!(
        git.merge_no_commit(&theirs),
        Err(Error::OperationInProgress("merge"))
    ));
    assert_eq!(p.a_git.merge_head().unwrap(), Some(side));
}

#[test]
fn a_merge_that_cannot_start_leaves_no_merge() {
    let remote = Remote::new();
    let (p, mine, theirs) = diverged(&remote, b"theirs\n", b"a\n");
    std::fs::write(p.a.repo().join("base"), b"changed here\n").unwrap();
    assert!(p.a_git.merge_no_commit(&theirs).is_err());
    assert_eq!(p.a_git.merge_head().unwrap(), None);
    assert_eq!(p.a_git.head().unwrap(), Some(mine));
}

#[test]
fn a_missing_identity_is_reported_with_the_setup_command() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    m.clone_remote(&remote);
    let git = m.git_without_identity();
    m.write("a", b"1\n");
    git.stage(&["a"]).unwrap();
    let err = git.commit("First").unwrap_err();
    assert!(matches!(err, Error::GitIdentityMissing), "{err}");
    assert!(err.to_string().contains("git config --global user.email"));
}

#[test]
fn a_merge_commit_without_an_identity_is_reported_and_leaves_no_merge() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    let mine = commit_file(&p.a, &p.a_git, "a", b"1\n", "A1");

    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    let git = p.a.git_without_identity();
    let err = git.merge(&theirs, "Merge").unwrap_err();
    assert!(matches!(err, Error::GitIdentityMissing), "{err}");
    assert_eq!(git.operation_in_progress().unwrap(), None);
    assert_eq!(git.head().unwrap(), Some(mine));
    p.a.assert_clean();
}

#[test]
fn a_missing_work_tree_is_reported_as_a_git_error() {
    let m = Machine::new("Test A");
    let err = m.git().head().unwrap_err();
    assert!(matches!(err, Error::Git { .. }), "{err}");
}

#[test]
fn a_missing_repository_is_not_found_in_parent_directories() {
    let m = Machine::new("Test A");
    run_git(m.home(), &m.env.git_env, &["init", "--quiet"]);
    run_git(
        m.home(),
        &m.env.git_env,
        &["commit", "--quiet", "--allow-empty", "-m", "Home"],
    );
    std::fs::create_dir_all(m.repo()).unwrap();
    assert!(matches!(m.git().head(), Err(Error::Git { .. })));
}

#[test]
fn clone_failure_is_a_git_error_and_leaves_no_directory() {
    let m = Machine::new("Test A");
    std::fs::create_dir(m.env.paths().root).unwrap();
    let err = Git::clone_repo(
        "https://user:s3cret@127.0.0.1:1/x.git",
        &m.repo(),
        &m.env.git_env,
        &Running::default(),
    )
    .unwrap_err();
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
    assert!(!err.to_string().contains("s3cret"), "{err}");
    assert!(!m.repo().exists());
}

#[test]
fn a_clone_takes_nothing_from_the_template_of_the_user() {
    let remote = Remote::new();
    let mut a = Machine::new("Test A");
    a.write_home("template/info/attributes", b"* text eol=lf\n", 0o644);
    let template = a.home().join("template");
    a.add_git_config("init.templateDir", template.to_str().unwrap());
    let git = a.clone_remote(&remote);

    let commit = commit_file(&a, &git, "a", b"1\r\n", "A1");
    git.push().unwrap();
    assert_eq!(remote.show(&commit, "a"), b"1\r\n");
}

#[test]
fn repository_settings_do_not_change_commits_merges_or_pushes() {
    let remote = Remote::new();
    let p = shared(&remote);
    let hooks = p.a.home().join("hooks");
    std::fs::create_dir(&hooks).unwrap();
    for hook in ["pre-commit", "commit-msg", "pre-merge-commit", "pre-push"] {
        let path = hooks.join(hook);
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (key, value) in [
        ("commit.gpgsign", "true"),
        ("gpg.program", "/nonexistent"),
        ("core.hooksPath", hooks.to_str().unwrap()),
        ("merge.ff", "only"),
        ("merge.verifySignatures", "true"),
        ("commit.cleanup", "strip"),
        ("push.gpgSign", "true"),
        ("push.recurseSubmodules", "only"),
        // git before 2.46 ignores `diff.trustExitCode`.
        ("diff.external", "true"),
        ("diff.trustExitCode", "true"),
        ("diff.orderFile", "/nonexistent"),
        // git before 2.54 ignores hooks in the configuration.
        ("hook.refuse.event", "pre-push"),
        ("hook.refuse.command", "false"),
    ] {
        p.a.run_git(&["config", key, value]);
    }

    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "a", b"1\n", "A1\n\n# kept");
    assert!(
        p.a.run_git(&["log", "-1", "--format=%B"])
            .contains("# kept")
    );

    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();
    assert_eq!(
        p.a_git.merge(&theirs, "Merge").unwrap(),
        MergeOutcome::Merged
    );
    p.a_git.push().unwrap();
    assert_eq!(remote.branch_tip("main"), p.a_git.head().unwrap().unwrap());
}

fn read(m: &Machine, rel: &str) -> Vec<u8> {
    std::fs::read(m.repo().join(rel)).unwrap()
}

#[test]
fn restore_to_head_works_before_the_first_commit() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    a.write("kumo.toml", b"x");
    a.write("store/junk", b"x");
    git.stage(&["kumo.toml"]).unwrap();

    git.restore_to_head(&KUMO_PATHS).unwrap();
    a.assert_clean();
    assert!(!a.repo().join("kumo.toml").exists());
    assert!(!a.repo().join("store").exists());
}

#[test]
fn restore_to_head_restores_kumo_paths_and_unstages_the_rest() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    a.write("kumo.toml", b"1\n");
    a.write("entries/a.toml", b"a\n");
    a.write("entries/b.toml", b"b\n");
    git.stage(&["kumo.toml", "entries"]).unwrap();
    git.commit("First").unwrap();

    a.write("kumo.toml", b"changed\n");
    std::fs::remove_file(a.repo().join("entries/a.toml")).unwrap();
    std::fs::remove_file(a.repo().join("entries/b.toml")).unwrap();
    std::os::unix::fs::symlink("/nonexistent", a.repo().join("entries/b.toml")).unwrap();
    a.write("entries/new.toml", b"new\n");
    a.write("store/junk", b"x");
    a.write("README", b"mine\n");
    git.stage(&["README", "entries/new.toml"]).unwrap();

    git.restore_to_head(&KUMO_PATHS).unwrap();
    assert_eq!(read(&a, "kumo.toml"), b"1\n");
    assert_eq!(read(&a, "entries/a.toml"), b"a\n");
    let b = a.repo().join("entries/b.toml");
    assert!(std::fs::symlink_metadata(&b).unwrap().is_file());
    assert_eq!(read(&a, "entries/b.toml"), b"b\n");
    for gone in ["entries/new.toml", "store"] {
        assert!(!a.repo().join(gone).exists(), "{gone}");
    }
    assert_eq!(read(&a, "README"), b"mine\n");
    assert_eq!(a.status(), ["?? README"]);
}

#[test]
fn restore_to_head_with_no_paths_deletes_nothing() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    a.write("untracked", b"x");
    git.stage(&["untracked"]).unwrap();
    git.restore_to_head(&[]).unwrap();
    assert_eq!(read(&a, "untracked"), b"x");
    assert_eq!(a.status(), ["?? untracked"]);
}

#[test]
fn remote_branches_are_named_without_the_head_of_the_remote() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let a_git = a.clone_remote(&remote);
    assert_eq!(a_git.remote_branches().unwrap(), [""; 0]);
    commit_file(&a, &a_git, "a", b"1\n", "First");
    a_git.push().unwrap();
    let b = Machine::new("Test B");
    let b_git = b.clone_remote(&remote);
    assert_eq!(
        b.run_git(&["symbolic-ref", "refs/remotes/origin/HEAD"])
            .trim_end(),
        "refs/remotes/origin/main"
    );
    assert_eq!(b_git.remote_branches().unwrap(), ["main"]);
}

#[test]
fn committed_symlinks_are_checked_out_as_files() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let a_git = a.clone_remote(&remote);
    std::os::unix::fs::symlink("/nonexistent", a.repo().join("entries")).unwrap();
    a.run_git(&["add", "entries"]);
    a.run_git(&["commit", "--quiet", "-m", "Link"]);
    a_git.push().unwrap();

    let b = Machine::new("Test B");
    b.clone_remote(&remote);
    let entries = b.repo().join("entries");
    assert!(std::fs::symlink_metadata(&entries).unwrap().is_file());
    assert_eq!(std::fs::read(entries).unwrap(), b"/nonexistent");
}

#[test]
fn ignored_paths_are_still_staged() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    commit_file(&a, &git, ".gitignore", b"store/\n", "Ignore");
    let id = commit_file(&a, &git, "store/x", b"x", "Store");
    let rev = format!("{id}:store/x");
    assert_eq!(a.run_git(&["cat-file", "blob", &rev]), "x");
}

#[test]
fn merge_base_and_ancestry() {
    let remote = Remote::new();
    let p = shared(&remote);
    let base = p.a_git.head().unwrap().unwrap();
    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    let mine = commit_file(&p.a, &p.a_git, "a", b"1\n", "A1");
    p.a_git.fetch().unwrap();
    let theirs = p.a_git.upstream_head().unwrap().unwrap();

    assert_eq!(
        p.a_git.merge_base(&mine, &theirs).unwrap(),
        Some(base.clone())
    );
    assert!(p.a_git.is_ancestor(&base, &mine).unwrap());
    assert!(p.a_git.is_ancestor(&mine, &mine).unwrap());
    assert!(!p.a_git.is_ancestor(&theirs, &mine).unwrap());

    let orphan: CommitId =
        p.a.run_git(&["commit-tree", "HEAD^{tree}", "-m", "Orphan"])
            .trim_end()
            .parse()
            .unwrap();
    assert_eq!(p.a_git.merge_base(&mine, &orphan).unwrap(), None);
    assert!(!p.a_git.is_ancestor(&orphan, &mine).unwrap());
}

#[test]
fn list_dir_names_the_items_of_one_directory() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    a.write("entries/a.toml", b"a");
    a.write("entries/big", &[0; 5000]);
    a.write("entries/sub/b", b"b");
    a.write("other", b"o");
    git.stage(&["entries", "other"]).unwrap();
    let id = git.commit("Files").unwrap().unwrap();

    let items = git.list_dir(&id, "entries").unwrap();
    let summary: Vec<_> = items
        .iter()
        .map(|item| (item.name.as_str(), item.mode, item.size))
        .collect();
    assert_eq!(
        summary,
        [
            ("a.toml", ItemMode::Regular, Some(1)),
            ("big", ItemMode::Regular, Some(5000)),
            ("sub", ItemMode::Tree, None),
        ]
    );
    assert_eq!(git.read_blobs(&[items[0].object.clone()]).unwrap(), [b"a"]);
    assert_eq!(git.list_dir(&id, "store").unwrap(), []);
    assert_eq!(git.list_dir(&id, "other").unwrap(), []);
}

#[test]
fn list_top_names_the_mode_and_size_of_each_top_level_item() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    a.write("kumo.toml", b"version = 1\n");
    a.write(".gitattributes", b"store/* binary\n");
    a.write("entries/a.toml", b"a");
    a.write("store/x", &[0; 5000]);
    a.write("sub/f", b"f");
    a.write("run", b"#!/bin/sh\n");
    let run = a.repo().join("run");
    std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("missing target", a.repo().join("link")).unwrap();
    let paths = [
        "kumo.toml",
        ".gitattributes",
        "entries",
        "store",
        "sub",
        "run",
        "link",
    ];
    git.stage(&paths).unwrap();
    let first = git.commit("Files").unwrap().unwrap();
    let cacheinfo = format!("160000,{first},module");
    a.run_git(&["update-index", "--add", "--cacheinfo", &cacheinfo]);
    let id = git.commit("Submodule").unwrap().unwrap();

    let items = git.list_top(&id).unwrap();
    let summary: Vec<_> = items
        .iter()
        .map(|item| (item.name.as_str(), item.mode))
        .collect();
    assert_eq!(
        summary,
        [
            (".gitattributes", ItemMode::Regular),
            ("entries", ItemMode::Tree),
            ("kumo.toml", ItemMode::Regular),
            ("link", ItemMode::Symlink),
            ("module", ItemMode::Submodule),
            ("run", ItemMode::Executable),
            ("store", ItemMode::Tree),
            ("sub", ItemMode::Tree),
        ]
    );
    for item in &items {
        let expected = match item.mode.kind() {
            ItemKind::Blob => Some(
                a.run_git(&["cat-file", "-s", item.object.as_str()])
                    .trim_end()
                    .parse()
                    .unwrap(),
            ),
            ItemKind::Tree | ItemKind::Submodule => None,
        };
        assert_eq!(item.size, expected, "{}", item.name);
    }
}

#[test]
fn read_blobs_returns_exact_bytes_in_order_up_to_the_limit() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    let bytes = [0, 0xff, b'\n', b'\r', b'x'];
    a.write(".gitattributes", b"store/* binary\n");
    a.write("store/x", &bytes);
    a.write("store/empty", b"");
    git.stage(&[".gitattributes", "store"]).unwrap();
    let id = git.commit("Store").unwrap().unwrap();
    let items = git.list_dir(&id, "store").unwrap();
    let (empty, x) = (items[0].object.clone(), items[1].object.clone());

    assert_eq!(
        git.read_blobs(&[x.clone(), empty.clone(), x.clone()])
            .unwrap(),
        [bytes.to_vec(), Vec::new(), bytes.to_vec()]
    );
    assert_eq!(git.read_blobs(&[]).unwrap(), Vec::<Vec<u8>>::new());

    let dir = tempfile::tempdir().unwrap();
    let large = dir.path().join("large");
    let size = usize::try_from(MAX_BLOB_BYTES).unwrap() + 1;
    std::fs::write(&large, vec![0; size]).unwrap();
    let large: ObjectId = a
        .run_git(&["hash-object", "-w", large.to_str().unwrap()])
        .trim_end()
        .parse()
        .unwrap();
    assert!(matches!(
        git.read_blobs(&[x, large]),
        Err(Error::BlobTooLarge { .. })
    ));
    let missing: ObjectId = "0".repeat(40).parse().unwrap();
    assert!(matches!(
        git.read_blobs(&[missing]),
        Err(Error::GitOutput { .. })
    ));
}

#[test]
fn operations_stopped_halfway_are_reported() {
    let remote = Remote::new();
    let p = shared(&remote);
    let theirs = commit_file(&p.b, &p.b_git, "base", b"theirs\n", "B1");
    p.b_git.push().unwrap();
    let first = commit_file(&p.a, &p.a_git, "base", b"mine\n", "A1");
    commit_file(&p.a, &p.a_git, "base", b"mine again\n", "A2");
    p.a_git.fetch().unwrap();
    assert_eq!(p.a_git.operation_in_progress().unwrap(), None);

    for (start, abort, operation) in [
        (
            vec!["merge", "--no-edit", theirs.as_str()],
            "merge",
            "merge",
        ),
        (
            vec!["cherry-pick", theirs.as_str()],
            "cherry-pick",
            "cherry-pick",
        ),
        (
            vec!["revert", "--no-edit", first.as_str()],
            "revert",
            "revert",
        ),
        (vec!["rebase", theirs.as_str()], "rebase", "rebase"),
    ] {
        assert!(!p.a.try_git(&start), "{start:?} should stop on a conflict");
        assert_eq!(
            p.a_git.operation_in_progress().unwrap(),
            Some(operation),
            "{start:?}"
        );
        p.a.run_git(&[abort, "--abort"]);
        assert_eq!(p.a_git.operation_in_progress().unwrap(), None, "{start:?}");
    }
}

#[test]
fn a_push_behind_the_remote_is_rejected() {
    let remote = Remote::new();
    let p = shared(&remote);
    commit_file(&p.b, &p.b_git, "b", b"1\n", "B1");
    p.b_git.push().unwrap();
    commit_file(&p.a, &p.a_git, "a", b"1\n", "A1");
    assert!(matches!(p.a_git.push(), Err(Error::PushRejected)));
    p.a_git.fetch().unwrap();
    assert!(matches!(p.a_git.push(), Err(Error::PushRejected)));
}

#[test]
fn a_push_a_hook_refuses_reports_the_reason_and_the_hook_lines() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    commit_file(&a, &git, "a", b"1\n", "A1");
    git.push().unwrap();
    commit_file(&a, &git, "a", b"2\n", "A2");
    let tip = remote.branch_tip("main");
    remote.reject_pushes();
    match git.push() {
        Err(Error::PushRefused { reason, stderr }) => {
            assert_eq!(reason, "pre-receive hook declined");
            assert_eq!(stderr, "");
        }
        other => panic!("{other:?}"),
    }
    remote.run_on_push("echo 'closed for now' >&2; printf 'a\\033[31mb\\n' >&2; exit 1");
    match git.push() {
        Err(error @ Error::PushRefused { .. }) => assert_eq!(
            error.to_string(),
            "the remote refused the push (pre-receive hook declined): remote: closed for now\n\
             remote: a?[31mb"
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(remote.branch_tip("main"), tip);
}

/// The quarantine directories in which the remote keeps the objects of a push until its
/// pre-receive hook accepts them.
fn quarantines(remote: &Remote) -> Vec<String> {
    std::fs::read_dir(remote.path().join("objects"))
        .unwrap()
        .map(|item| item.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("incoming"))
        .collect()
}

/// Waits up to 10 seconds for `done`, checking every 20 ms.
fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stopped_push_ends_at_once_with_its_hook_and_changes_nothing() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let running = Running::default();
    let git = a.clone_remote(&remote).with_running(&running);
    commit_file(&a, &git, "a", b"1\n", "A1");
    git.push().unwrap();
    let pushed = commit_file(&a, &git, "a", b"2\n", "A2");
    let tip = remote.branch_tip("main");
    let marks = tempfile::tempdir().unwrap();
    let pid_file = marks.path().join("hook-pid");
    let ended = marks.path().join("hook-ended");
    remote.run_on_push(&format!(
        "echo $$ > '{}.tmp' && mv '{0}.tmp' '{0}'; sleep 30; touch '{}'",
        pid_file.display(),
        ended.display()
    ));
    std::thread::scope(|scope| {
        let pushing = scope.spawn(|| git.push());
        wait_for("the hook to start", || pid_file.exists());
        assert_eq!(quarantines(&remote).len(), 1);
        let stopped_at = Instant::now();
        running.stop();
        let result = pushing.join().unwrap();
        assert!(stopped_at.elapsed() < Duration::from_secs(5));
        assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    });
    let hook_pid = std::fs::read_to_string(&pid_file).unwrap();
    wait_for("the hook to end", || {
        !Command::new("/bin/kill")
            .args(["-0", hook_pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    });
    assert!(!ended.exists());
    assert_eq!(remote.branch_tip("main"), tip);
    let has_pushed_commit = Command::new("git")
        .arg("--git-dir")
        .arg(remote.path())
        .args(["cat-file", "-e", pushed.as_str()])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!has_pushed_commit);
    assert!(matches!(git.push(), Err(Error::Quitting)));
    assert!(matches!(git.fetch(), Err(Error::Quitting)));
}

#[test]
fn reset_keep_moves_the_branch_and_its_files() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let git = a.clone_remote(&remote);
    let first = commit_file(&a, &git, "a", b"1\n", "First");
    commit_file(&a, &git, "a", b"2\n", "Second");
    a.write("untracked", b"u");
    git.reset_keep(&first).unwrap();
    assert_eq!(git.head().unwrap(), Some(first));
    assert_eq!(std::fs::read(a.repo().join("a")).unwrap(), b"1\n");
    assert_eq!(std::fs::read(a.repo().join("untracked")).unwrap(), b"u");
}

#[test]
fn the_remote_url_is_read_from_the_config_with_credentials_hidden_until_origin_is_removed() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    let git = m.clone_remote(&remote);
    assert_eq!(git.remote_url().unwrap().as_deref(), Some(remote.url()));
    let long_token = format!("{}SECRET", "t/".repeat(1200));
    let with_token = format!("https://me:{long_token}@example.invalid/me/.kumo.git");
    m.run_git(&["remote", "set-url", "origin", &with_token]);
    assert_eq!(
        git.remote_url().unwrap().as_deref(),
        Some("https://***@example.invalid/me/.kumo.git")
    );
    m.run_git(&["remote", "remove", "origin"]);
    assert_eq!(git.remote_url().unwrap(), None);
}

#[test]
fn git_in_the_c_locale_keeps_non_ascii_paths_file_names_and_messages() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    let home = m.home().join("홈 e\u{301}");
    std::fs::create_dir(&home).unwrap();
    let work = home.join("repo");
    let git = Git::clone_repo(remote.url(), &work, &m.env.git_env, &Running::default()).unwrap();
    std::fs::write(work.join("메모.txt"), "x\n").unwrap();
    git.stage(&["메모.txt"]).unwrap();
    let commit = git.commit("Add 메모 from 맥북").unwrap().unwrap();
    git.push().unwrap();
    git.fetch().unwrap();
    assert_eq!(git.upstream_head().unwrap(), Some(commit.clone()));
    let names: Vec<String> = git
        .list_top(&commit)
        .unwrap()
        .into_iter()
        .map(|item| item.name)
        .collect();
    assert_eq!(names, ["메모.txt"]);
    let subject = run_git(&work, &m.env.git_env, &["log", "-1", "--format=%s"]);
    assert_eq!(
        String::from_utf8(subject).unwrap().trim_end(),
        "Add 메모 from 맥북"
    );
}

#[test]
fn a_path_only_the_second_parent_of_a_merge_had_is_found_in_history() {
    let remote = Remote::new();
    let m = Machine::new("Test A");
    let git = m.clone_remote(&remote);
    commit_file(&m, &git, "base.txt", b"base\n", "Base");
    let main = git.branch().unwrap();
    m.run_git(&["checkout", "--quiet", "-b", "side"]);
    commit_file(&m, &git, "entries/x.toml", b"x\n", "Add x");
    m.run_git(&["rm", "--quiet", "entries/x.toml"]);
    m.run_git(&["commit", "--quiet", "-m", "Remove x"]);
    m.run_git(&["checkout", "--quiet", &main]);
    commit_file(&m, &git, "other.txt", b"other\n", "Other");
    m.run_git(&["merge", "--quiet", "--no-ff", "-m", "Merge", "side"]);
    assert!(git.path_in_history("entries/x.toml").unwrap());
    assert!(!git.path_in_history("entries/never.toml").unwrap());
}

/// The environment for a `git` in `dir` that exits 0 when its arguments have `option`, else 128.
fn git_requiring(dir: &TempDir, option: &str) -> [(OsString, OsString); 1] {
    write_script(
        &dir.path().join("git"),
        &format!("#!/bin/sh\ncase \" $* \" in *' {option} '*) exit 0 ;; esac\nexit 128\n"),
    );
    [("PATH".into(), dir.path().into())]
}

#[test]
fn staged_changes_are_looked_for_without_the_diff_tool_of_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let git = Git::new(dir.path(), &git_requiring(&dir, "--no-ext-diff"));
    assert!(git.commit("Nothing").unwrap().is_none());
}

#[test]
fn a_push_skips_the_pre_push_hooks_of_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let git = Git::new(dir.path(), &git_requiring(&dir, "--no-verify"));
    git.push().unwrap();
}

/// A `git` that prints its arguments shows that the configuration of a repository in the current
/// folder is not read.
#[test]
fn the_url_in_use_is_read_outside_any_repository_and_never_as_an_option() {
    let dir = tempfile::tempdir().unwrap();
    write_script(&dir.path().join("git"), "#!/bin/sh\necho \"$*\"\n");
    let env = [(
        "PATH".into(),
        format!("{}:/bin", dir.path().display()).into(),
    )];
    let args = Git::url_in_use("--upload-pack=x", &env).unwrap();
    assert!(
        args.ends_with(" -C / ls-remote --get-url -- --upload-pack=x"),
        "{args}"
    );
}

#[test]
fn git_without_the_command_line_tools_is_reported_even_where_exit_1_means_no() {
    let messages = [
        "xcrun: error: invalid active developer path (/Library/Developer/CommandLineTools), \
         missing xcrun at: /Library/Developer/CommandLineTools/usr/bin/xcrun",
        "xcode-select: note: No developer tools were found, requesting install.",
    ];
    for message in messages {
        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("git");
        std::fs::write(&fake, format!("#!/bin/sh\necho '{message}' >&2\nexit 1\n")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = [(
            "PATH".into(),
            format!("{}:/bin", dir.path().display()).into(),
        )];
        let git = Git::new(dir.path(), &env);
        assert!(
            matches!(git.head(), Err(Error::DeveloperToolsMissing)),
            "{message}"
        );
        assert!(
            matches!(git.branch(), Err(Error::DeveloperToolsMissing)),
            "{message}"
        );
        assert!(
            matches!(
                Git::url_in_use("/r.git", &env),
                Err(Error::DeveloperToolsMissing)
            ),
            "{message}"
        );
        assert!(
            matches!(
                git.tree_sizes(&["HEAD:".to_owned()]),
                Err(Error::DeveloperToolsMissing)
            ),
            "{message}"
        );
        assert!(
            matches!(
                Git::clone_repo("/r.git", &dir.path().join("c"), &env, &Running::default()),
                Err(Error::DeveloperToolsMissing)
            ),
            "{message}"
        );
    }
}

#[test]
fn a_missing_git_program_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let env = [("PATH".into(), dir.path().into())];
    assert!(matches!(
        Git::new(dir.path(), &env).head(),
        Err(Error::GitSpawn(_))
    ));
}

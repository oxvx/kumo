use kumo::Error;
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::state::State;
use kumo::sync::commit::RepoWrite;

use crate::support::started;

fn id() -> EntryId {
    "000000000001".parse().unwrap()
}

fn entry() -> Entry {
    Entry {
        path: "~/.zshrc".parse().unwrap(),
        permissions: "0644".parse().unwrap(),
        encryption: Encryption::File,
    }
}

#[test]
fn dropping_a_write_puts_the_repository_back() {
    let (_remote, a, ctx) = started();
    let mut repo_write = RepoWrite::begin(&ctx).unwrap();
    repo_write.write_store_file(id(), b"stored").unwrap();
    repo_write.write_entry_file(id(), &entry()).unwrap();
    drop(repo_write);
    a.assert_clean();
    assert!(!a.repo().join("store").exists());
    assert!(!a.repo().join("entries").exists());
}

#[test]
fn a_commit_has_the_trailer_and_advances_the_base() {
    let (_remote, a, ctx) = started();
    let parent = a.git().head().unwrap().unwrap();
    let mut state = State::load(&ctx.paths().state).unwrap();

    let mut repo_write = RepoWrite::begin(&ctx).unwrap();
    repo_write.write_store_file(id(), b"stored").unwrap();
    repo_write.write_entry_file(id(), &entry()).unwrap();
    let commit = repo_write.commit("Add ~/.zshrc", &mut state).unwrap();

    assert_eq!(state.base_commit, Some(commit.clone()));
    assert_eq!(a.git().head().unwrap(), Some(commit.clone()));
    assert_eq!(
        a.run_git(&["log", "-1", "--format=%B"]).trim_end(),
        "Add ~/.zshrc\n\nMachine: Test A"
    );
    assert_eq!(
        a.changed_paths(&parent, &commit),
        ["entries/000000000001.toml", "store/000000000001"]
    );
    assert_eq!(
        State::load(&ctx.paths().state).unwrap().base_commit,
        Some(commit)
    );
    a.assert_clean();
}

#[test]
fn an_empty_commit_is_an_error_and_saves_no_state() {
    let (_remote, a, ctx) = started();
    let head = a.git().head().unwrap();
    let before = State::load(&ctx.paths().state).unwrap();
    let repo_write = RepoWrite::begin(&ctx).unwrap();
    assert!(matches!(
        repo_write.commit("Nothing", &mut State::default()),
        Err(Error::NothingToCommit)
    ));
    assert_eq!(a.git().head().unwrap(), head);
    assert_eq!(State::load(&ctx.paths().state).unwrap(), before);
}

#[test]
fn begin_clears_what_a_killed_run_left() {
    let (_remote, a, ctx) = started();
    a.write("store/junk", b"x");
    a.write(".kumo-0123456789abcdef.tmp", b"x");
    a.write("kumo.toml", b"format = 1\n# changed\n");
    drop(RepoWrite::begin(&ctx).unwrap());
    a.assert_clean();
}

#[test]
fn begin_refuses_an_operation_in_progress_or_a_detached_head() {
    let (_remote, a, ctx) = started();
    let head = a.git().head().unwrap().unwrap();

    std::fs::write(a.repo().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx),
        Err(Error::OperationInProgress("merge"))
    ));
    std::fs::remove_file(a.repo().join(".git/MERGE_HEAD")).unwrap();
    std::fs::create_dir(a.repo().join(".git/rebase-merge")).unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx),
        Err(Error::OperationInProgress("rebase"))
    ));
    std::fs::remove_dir(a.repo().join(".git/rebase-merge")).unwrap();

    a.run_git(&["checkout", "--quiet", "--detach"]);
    assert!(matches!(RepoWrite::begin(&ctx), Err(Error::DetachedHead)));
}

use kumo::Error;
use kumo::data::entry::{Encryption, Entry, EntryId};
use kumo::state::State;
use kumo::sync::Ctx;
use kumo::sync::commit::{RepoWrite, StartingHead};

use crate::support::{World, started};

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

/// [`RepoWrite::begin`] from `HEAD` as it is now.
fn begin(ctx: &Ctx) -> kumo::Result<RepoWrite<'_>> {
    RepoWrite::begin(ctx, &StartingHead::read(ctx)?)
}

#[test]
fn dropping_a_write_puts_the_repository_back() {
    let (_remote, a, ctx) = started();
    let mut repo_write = begin(&ctx).unwrap();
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

    let mut repo_write = begin(&ctx).unwrap();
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
    let repo_write = begin(&ctx).unwrap();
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
    drop(begin(&ctx).unwrap());
    a.assert_clean();
}

#[test]
fn reading_the_start_changes_nothing_in_the_work_tree() {
    let (_remote, a, ctx) = started();
    a.write("store/junk", b"x");
    a.write("README", b"x");
    a.run_git(&["add", "README"]);
    let status = a.status();
    StartingHead::read(&ctx).unwrap();
    assert_eq!(a.status(), status);
}

#[test]
fn begin_refuses_an_operation_in_progress_or_a_detached_head() {
    let (_remote, a, ctx) = started();
    let head = a.git().head().unwrap().unwrap();
    let start = StartingHead::read(&ctx).unwrap();

    std::fs::write(a.repo().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::OperationInProgress("merge"))
    ));
    assert!(matches!(
        StartingHead::read(&ctx),
        Err(Error::OperationInProgress("merge"))
    ));
    std::fs::remove_file(a.repo().join(".git/MERGE_HEAD")).unwrap();
    std::fs::create_dir(a.repo().join(".git/rebase-merge")).unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::OperationInProgress("rebase"))
    ));
    std::fs::remove_dir(a.repo().join(".git/rebase-merge")).unwrap();
    let apply = a.repo().join(".git/rebase-apply");
    std::fs::create_dir(&apply).unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::OperationInProgress("rebase"))
    ));
    std::fs::write(apply.join("applying"), "").unwrap();
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::OperationInProgress("am"))
    ));
    std::fs::remove_dir_all(&apply).unwrap();

    a.run_git(&["checkout", "--quiet", "--detach"]);
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::DetachedHead)
    ));
    assert!(matches!(StartingHead::read(&ctx), Err(Error::DetachedHead)));
}

#[test]
fn begin_refuses_a_commit_made_after_the_start() {
    let (_remote, a, ctx) = started();
    let start = StartingHead::read(&ctx).unwrap();
    a.write("store/junk", b"x");
    a.run_git(&["commit", "--quiet", "--allow-empty", "-m", "User"]);
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::HeadMoved)
    ));
    assert_eq!(a.status(), ["?? store/junk"]);
}

#[test]
fn begin_refuses_a_branch_switched_after_the_start() {
    let (_remote, a, ctx) = started();
    let start = StartingHead::read(&ctx).unwrap();
    a.run_git(&["checkout", "--quiet", "-b", "other"]);
    assert!(matches!(
        RepoWrite::begin(&ctx, &start),
        Err(Error::HeadMoved)
    ));
}

#[test]
fn a_commit_after_head_moved_is_refused_and_not_cleaned_up() {
    let (_remote, a, ctx) = started();
    let mut state = State::load(&ctx.paths().state).unwrap();
    let before = state.clone();
    let mut repo_write = begin(&ctx).unwrap();
    repo_write.write_store_file(id(), b"stored").unwrap();
    a.run_git(&["commit", "--quiet", "--allow-empty", "-m", "User"]);
    let moved = a.git().head().unwrap();
    assert!(matches!(
        repo_write.commit("Update ~/.zshrc", &mut state),
        Err(Error::HeadMoved)
    ));
    assert_eq!(a.git().head().unwrap(), moved);
    assert_eq!(state, before);
    assert_eq!(a.status(), ["?? store/000000000001"]);
    drop(begin(&ctx).unwrap());
    a.assert_clean();
}

#[test]
fn entries_are_removed_only_after_the_checks_of_the_commit() {
    let w = World::new();
    let mut repo_write = begin(&w.b_ctx).unwrap();
    repo_write.remove_entry(w.zshrc);
    let head = w.b.git().head().unwrap().unwrap();
    std::fs::write(w.b.repo().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    assert!(matches!(
        repo_write.commit("Stop tracking ~/.zshrc", &mut w.b.state()),
        Err(Error::OperationInProgress("merge"))
    ));
    w.b.assert_clean();
}

#[test]
fn a_write_dropped_during_an_operation_leaves_the_repository_alone() {
    let (_remote, a, ctx) = started();
    let mut repo_write = begin(&ctx).unwrap();
    repo_write.write_store_file(id(), b"stored").unwrap();
    a.write("README", b"user\n");
    a.run_git(&["add", "README"]);
    let head = a.git().head().unwrap().unwrap();
    std::fs::write(a.repo().join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    let mut state = State::load(&ctx.paths().state).unwrap();
    assert!(matches!(
        repo_write.commit("Update ~/.zshrc", &mut state),
        Err(Error::OperationInProgress("merge"))
    ));
    assert_eq!(a.git().head().unwrap(), Some(head));
    assert_eq!(
        a.status(),
        ["A  README", "?? store/000000000001"],
        "the user's staged file and kumo's write stay"
    );
}

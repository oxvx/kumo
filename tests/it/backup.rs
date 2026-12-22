use std::os::unix::fs::{PermissionsExt, symlink};
use std::time::{Duration, UNIX_EPOCH};

use kumo::Error;
use kumo::env::Clock;
use kumo::sync::{BackupReport, SyncOutcome};

use crate::support::{
    Answer, FOLDER, START, World, pass, pass_and_confirm, sync_confirming, synced, try_sync,
    try_sync_failing, with_mode,
};

/// 30 days in seconds.
const KEEP: u64 = 30 * 24 * 60 * 60;

fn report(folder: &str, count: usize) -> BackupReport {
    BackupReport {
        folder: folder.to_owned(),
        count,
    }
}

/// A sent `zsh 2` in `~/.zshrc`, which B has not received yet.
fn edited_on_a() -> World {
    let w = World::new();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    w
}

#[test]
fn replaced_files_are_backed_up_under_their_paths_and_new_files_are_not() {
    let w = World::new();
    w.a.add(&w.a_ctx, "d/e/f", b"f 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    let (_, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(backups, None, "a new file replaces nothing");
    w.b.assert_no_backups();

    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    w.a.write_home("d/e/f", b"f 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let (plan, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(plan.receive.len(), 2, "{plan:?}");
    assert_eq!(backups, Some(report(FOLDER, 2)));
    assert_eq!(w.b.read_backup(FOLDER, ".zshrc"), b"zsh 1\n");
    assert_eq!(w.b.read_backup(FOLDER, "d/e/f"), b"f 1\n");
    let folder = w.b.env.paths().backups.join(FOLDER);
    for dir in [w.b.env.paths().backups, folder.clone(), folder.join("d/e")] {
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{dir:?}");
    }
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
    w.b.assert_clean();
}

#[test]
fn a_symlinked_home_file_backs_up_its_target_under_the_entry_path() {
    let w = edited_on_a();
    let real = w.b.home().join("real");
    std::fs::create_dir(&real).unwrap();
    std::fs::rename(w.b.home().join(".zshrc"), real.join("zshrc")).unwrap();
    symlink("real/zshrc", w.b.home().join(".zshrc")).unwrap();

    let (_, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(backups, Some(report(FOLDER, 1)));
    assert_eq!(w.b.read_backup(FOLDER, ".zshrc"), b"zsh 1\n");
    assert_eq!(std::fs::read(real.join("zshrc")).unwrap(), b"zsh 2\n");
    let link = std::fs::symlink_metadata(w.b.home().join(".zshrc")).unwrap();
    assert!(link.file_type().is_symlink());
}

#[test]
fn sending_only_makes_no_backup_folder() {
    let w = World::new();
    w.b.write_home(".zshrc", b"from b\n", 0o600);
    let (plan, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(plan.send.len(), 1, "{plan:?}");
    assert_eq!(backups, None);
    w.b.assert_no_backups();
}

#[test]
fn folders_more_than_30_days_old_are_removed_when_a_sync_starts() {
    let w = World::new();
    let backups = w.b.env.paths().backups;
    let make_old = || {
        for name in [
            "20231015T221319Z",
            "20231015T221319Z-2",
            "20231015T221320Z",
            "notes",
        ] {
            std::fs::create_dir_all(backups.join(name).join("d")).unwrap();
        }
    };
    make_old();
    assert_eq!(try_sync(&w.b_ctx, []).unwrap(), SyncOutcome::UpToDate);
    assert_eq!(w.b.backup_folders(), ["20231015T221320Z", "notes"]);

    make_old();
    w.a.write_home(".zshrc", b"zsh 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    let declined = [pass(), Answer::Confirm(false)];
    assert_eq!(
        try_sync(&w.b_ctx, declined).unwrap(),
        SyncOutcome::Cancelled
    );
    assert_eq!(w.b.backup_folders(), ["20231015T221320Z", "notes"]);
}

#[test]
fn a_second_sync_in_the_same_second_adds_a_suffix_that_is_removed_later() {
    let w = edited_on_a();
    synced(&w.b_ctx, pass_and_confirm());
    w.a.write_home(".zshrc", b"zsh 3\n", 0o600);
    sync_confirming(&w.a_ctx);
    let (_, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(backups, Some(report(&format!("{FOLDER}-2"), 1)));
    assert_eq!(
        w.b.read_backup(&format!("{FOLDER}-2"), ".zshrc"),
        b"zsh 2\n"
    );
    assert_eq!(
        w.b.backup_folders(),
        [FOLDER.to_owned(), format!("{FOLDER}-2")]
    );

    let World { mut b, b_ctx, .. } = w;
    drop(b_ctx);
    b.env.clock = Clock::Fixed(UNIX_EPOCH + Duration::from_secs(START + KEEP + 1));
    let ctx = b.reopen().unwrap();
    assert_eq!(try_sync(&ctx, []).unwrap(), SyncOutcome::UpToDate);
    b.assert_no_backups();
}

#[test]
fn a_failed_removal_of_an_old_folder_does_not_stop_the_sync() {
    let w = edited_on_a();
    let old = w.b.env.paths().backups.join("20000101T000000Z");
    std::fs::create_dir_all(old.join("d")).unwrap();
    let restore = with_mode(&old, 0o500);

    let result = try_sync(&w.b_ctx, pass_and_confirm());
    drop(restore);
    assert!(
        matches!(result, Ok(SyncOutcome::Synced { .. })),
        "{result:?}"
    );
    assert_eq!(w.b.backup_folders(), ["20000101T000000Z", FOLDER]);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
}

#[test]
fn a_backups_folder_that_is_not_a_folder_stops_the_write_until_it_is() {
    let w = edited_on_a();
    let backups = w.b.env.paths().backups;
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), &backups).unwrap();
    let before = w.b.state();

    let failure = try_sync_failing(&w.b_ctx, pass_and_confirm()).unwrap_err();
    assert!(matches!(failure.error, Error::Io { .. }), "{failure:?}");
    assert_eq!(failure.backups, None);
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_eq!(w.b.state().base_commit, before.base_commit);

    std::fs::remove_file(&backups).unwrap();
    std::fs::write(&backups, b"a file\n").unwrap();
    let failure = try_sync_failing(&w.b_ctx, pass_and_confirm()).unwrap_err();
    assert!(matches!(failure.error, Error::Io { .. }), "{failure:?}");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 1\n");

    std::fs::remove_file(&backups).unwrap();
    let (_, backups) = synced(&w.b_ctx, pass_and_confirm());
    assert_eq!(backups, Some(report(FOLDER, 1)));
    assert_eq!(w.b.read_backup(FOLDER, ".zshrc"), b"zsh 1\n");
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
}

#[test]
fn a_refused_push_after_a_backup_reports_the_folder() {
    let w = edited_on_a();
    w.b.add(&w.b_ctx, ".b", b"b\n", 0o600, pass());
    w.remote.reject_pushes();

    let failure = try_sync_failing(&w.b_ctx, pass_and_confirm()).unwrap_err();
    assert!(
        matches!(failure.error, Error::PushRefused { .. }),
        "{failure:?}"
    );
    assert_eq!(failure.backups, Some(report(FOLDER, 1)));
    assert_eq!(w.b.read_home(".zshrc").unwrap(), b"zsh 2\n");
    assert_eq!(w.b.read_backup(FOLDER, ".zshrc"), b"zsh 1\n");
}

#[test]
fn a_failed_write_reports_the_backups_made_before_it() {
    let w = World::new();
    let x = w.a.add(&w.a_ctx, "x/f", b"x 1\n", 0o600, pass());
    let y = w.a.add(&w.a_ctx, "y/f", b"y 1\n", 0o600, pass());
    sync_confirming(&w.a_ctx);
    sync_confirming(&w.b_ctx);
    w.a.write_home("x/f", b"x 2\n", 0o600);
    w.a.write_home("y/f", b"y 2\n", 0o600);
    sync_confirming(&w.a_ctx);
    // Home files are written in entry id order: the folder of the later one is locked, so the
    // earlier one is backed up and written, then the later one is backed up and fails.
    let (first, last) = if x < y { ("x", "y") } else { ("y", "x") };
    let locked = w.b.home().join(last);
    let restore = with_mode(&locked, 0o500);

    let result = try_sync_failing(&w.b_ctx, pass_and_confirm());
    drop(restore);
    let failure = result.unwrap_err();
    assert!(matches!(failure.error, Error::Io { .. }), "{failure:?}");
    assert_eq!(failure.backups, Some(report(FOLDER, 2)));
    for (rel, old, now) in [(first, "1", "2"), (last, "1", "1")] {
        let path = format!("{rel}/f");
        assert_eq!(
            w.b.read_backup(FOLDER, &path),
            format!("{rel} {old}\n").as_bytes()
        );
        assert_eq!(
            w.b.read_home(&path).unwrap(),
            format!("{rel} {now}\n").as_bytes()
        );
    }
}

#[test]
fn old_folders_are_removed_even_when_the_fetch_fails() {
    let w = World::new();
    std::fs::create_dir_all(w.b.env.paths().backups.join("20000101T000000Z/d")).unwrap();
    w.b.run_git(&["remote", "set-url", "origin", "/nonexistent/remote.git"]);
    assert!(matches!(
        try_sync(&w.b_ctx, []),
        Err(Error::Git {
            command: "fetch",
            ..
        })
    ));
    w.b.assert_no_backups();
}

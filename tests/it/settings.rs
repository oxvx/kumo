use kumo::Error;
use kumo::config::{Appearance, Config};
use kumo::ops::settings::{rename, set_theme, stored_theme};

use crate::support::{Machine, Remote, new_pass};

#[test]
fn renaming_keeps_the_theme() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let mut ctx = a.first_run_with_theme(&remote, Appearance::Light);

    rename(&mut ctx, "Renamed".parse().unwrap()).unwrap();
    let config = Config::load(&ctx.paths().config).unwrap().unwrap();
    assert_eq!(config.machine.as_str(), "Renamed");
    assert_eq!(config.theme, Some(Appearance::Light));
}

#[test]
fn the_next_commit_after_a_rename_has_the_new_name() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let mut ctx = a.first_run(&remote);

    rename(&mut ctx, "Renamed".parse().unwrap()).unwrap();
    assert_eq!(ctx.machine_name().as_str(), "Renamed");
    a.add(&ctx, ".zshrc", b"zsh 1\n", 0o600, new_pass());
    let message = a.run_git(&["log", "-1", "--format=%B"]);
    assert!(
        message.trim_end().ends_with("\n\nMachine: Renamed"),
        "{message}"
    );

    drop(ctx);
    assert_eq!(a.reopen().unwrap().machine_name().as_str(), "Renamed");
}

#[test]
fn setting_the_theme_keeps_the_name() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let ctx = a.first_run_with_theme(&remote, Appearance::Light);

    set_theme(&ctx, Appearance::Dark).unwrap();
    let config = Config::load(&ctx.paths().config).unwrap().unwrap();
    assert_eq!(config.machine.as_str(), "Test A");
    assert_eq!(config.theme, Some(Appearance::Dark));
    assert_eq!(ctx.machine_name().as_str(), "Test A");
}

#[test]
fn a_missing_config_is_reported_and_the_name_kept() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let mut ctx = a.first_run(&remote);
    std::fs::remove_file(&ctx.paths().config).unwrap();

    assert!(matches!(
        rename(&mut ctx, "Renamed".parse().unwrap()),
        Err(Error::MachineNotSet)
    ));
    assert_eq!(ctx.machine_name().as_str(), "Test A");
    assert!(matches!(
        set_theme(&ctx, Appearance::Dark),
        Err(Error::MachineNotSet)
    ));
    assert!(!ctx.paths().config.exists());
}

#[test]
fn stored_theme_reads_without_the_lock() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    assert_eq!(stored_theme(&a.env), None);

    let ctx = a.first_run_with_theme(&remote, Appearance::Light);
    assert_eq!(stored_theme(&a.env), Some(Appearance::Light));
    let config = ctx.paths().config.clone();
    drop(ctx);

    std::fs::write(&config, "machine = \"Test A\"\ntheme = \"blue\"\n").unwrap();
    assert_eq!(stored_theme(&a.env), None);
}

#[test]
fn naming_the_machine_again_keeps_the_theme() {
    let remote = Remote::new();
    let a = Machine::new("Test A");
    let config = a.first_run(&remote).paths().config.clone();

    std::fs::write(&config, "machine = \"Test A\"\ntheme = \"dark\"\n").unwrap();
    a.rename("Renamed").unwrap();
    let saved = Config::load(&config).unwrap().unwrap();
    assert_eq!(saved.machine.as_str(), "Renamed");
    assert_eq!(saved.theme, Some(Appearance::Dark));

    std::fs::write(&config, "theme = \"dark\"\n").unwrap();
    assert!(matches!(a.reopen(), Err(Error::Parse { .. })));
    a.rename("Again").unwrap();
    let saved = Config::load(&config).unwrap().unwrap();
    assert_eq!(saved.machine.as_str(), "Again");
    assert_eq!(saved.theme, None);
}

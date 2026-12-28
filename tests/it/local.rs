use std::time::{Duration, SystemTime};

use kumo::config::Config;
use kumo::crypto::ContentHash;
use kumo::env::{Clock, Env};
use kumo::fs::lock::Lock;
use kumo::state::State;

#[test]
fn machine_files_round_trip_under_the_lock() {
    let home = tempfile::tempdir().unwrap();
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let env = Env {
        home: home.path().to_path_buf(),
        clock: Clock::Fixed(now),
        git_env: Vec::new(),
        curl_env: Vec::new(),
        current_exe: None,
    };
    let paths = env.paths();
    std::fs::create_dir_all(paths.data_repo.join(".git")).unwrap();

    let _lock = Lock::acquire(&paths.lock).unwrap();
    assert!(matches!(
        Lock::acquire(&paths.lock),
        Err(kumo::Error::Locked { .. })
    ));

    let config = Config {
        machine: "Test Machine".parse().unwrap(),
        theme: None,
    };
    config.save(&paths.config).unwrap();

    let mut state = State::default();
    state.record(
        "0123456789ab".parse().unwrap(),
        &"~/.zshrc".parse().unwrap(),
        ContentHash::of(b"content"),
    );
    state.set_last_sync(env.now());
    state.save(&paths.state).unwrap();

    assert_eq!(Config::load(&paths.config).unwrap(), Some(config));
    let loaded = State::load(&paths.state).unwrap();
    assert_eq!(loaded, state);
    assert_eq!(loaded.last_sync, Some(1_700_000_000));
}

#[test]
fn machine_files_need_the_machine_dir() {
    let home = tempfile::tempdir().unwrap();
    let paths = kumo::env::Paths::new(home.path());
    std::fs::create_dir_all(paths.data_repo.join(".git")).unwrap();

    let config = Config {
        machine: "Test Machine".parse().unwrap(),
        theme: None,
    };
    assert!(matches!(
        config.save(&paths.config),
        Err(kumo::Error::Io { .. })
    ));
    assert!(matches!(
        State::default().save(&paths.state),
        Err(kumo::Error::Io { .. })
    ));
    assert!(!paths.machine_dir.exists());
}

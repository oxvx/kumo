//! Integration tests. The modules share helpers through `pub` items, which no other crate sees.
#![allow(unreachable_pub)]

mod add;
mod automerge;
mod backup;
mod cli;
mod codec;
mod commit;
mod conflicts;
mod convert;
mod exposure;
mod files;
mod fixtures;
mod git;
mod init;
mod install;
mod local;
mod recovery;
mod session;
mod settings;
mod support;
mod sync;
mod update;
mod visibility;

/// Tests use scrypt `log_n` values below the production minimum, which needs `insecure-test-kdf`.
#[test]
fn test_builds_lower_the_kdf_minimum() {
    const { assert!(kumo::crypto::kdf::MIN_LOG_N < 17) }
}

/// crossterm brings in `filedescriptor` for `use-dev-tty`.
#[test]
fn the_only_crossterm_is_built_with_use_dev_tty() {
    let packages: Vec<&str> = include_str!("../../Cargo.lock")
        .split("[[package]]")
        .filter(|package| package.contains("\nname = \"crossterm\"\n"))
        .collect();
    assert_eq!(packages.len(), 1, "{packages:?}");
    assert!(packages[0].contains("\"filedescriptor\""), "{packages:?}");
}

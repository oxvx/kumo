//! Integration tests. The modules share helpers through `pub` items, which no other crate sees.
#![allow(unreachable_pub)]

mod add;
mod auto_merge;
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
mod local;
mod recovery;
mod session;
mod settings;
mod support;
mod sync;

/// Tests use scrypt `log_n` values below the production minimum, which needs `insecure-test-kdf`.
#[test]
fn test_builds_lower_the_kdf_minimum() {
    const { assert!(kumo::crypto::kdf::MIN_LOG_N < 17) }
}

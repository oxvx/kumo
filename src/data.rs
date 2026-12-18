//! The data repository format: `kumo.toml`, entries and stored content.

pub mod codec;
pub mod entry;
pub mod manifest;
pub mod syntax;

use crate::data::entry::EntryId;

pub const MANIFEST_FILE: &str = "kumo.toml";
pub const ATTRIBUTES_FILE: &str = ".gitattributes";
/// The exact contents of `.gitattributes` in every commit that has a `kumo.toml`.
pub const ATTRIBUTES_CONTENTS: &str = "store/* binary\n";
pub const ENTRIES_DIR: &str = "entries";
pub const STORE_DIR: &str = "store";
/// The top-level paths kumo writes in the work tree, apart from temporary files.
pub const KUMO_PATHS: [&str; 4] = [MANIFEST_FILE, ATTRIBUTES_FILE, ENTRIES_DIR, STORE_DIR];

/// Most entries a commit may have.
pub const MAX_ENTRIES: usize = 1000;
/// Largest total size of the store files of a commit, in bytes.
pub const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;
/// Largest `kumo.toml` or entry file, in bytes.
pub const MAX_TEXT_BYTES: u64 = 64 * 1024;

/// `entries/<id>.toml`, relative to the work tree.
pub fn entry_file(id: EntryId) -> String {
    format!("{ENTRIES_DIR}/{id}.toml")
}

/// `store/<id>`, relative to the work tree.
pub fn store_file(id: EntryId) -> String {
    format!("{STORE_DIR}/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_and_store_files_use_the_id() {
        let id: EntryId = "00ff10a0b0c0".parse().unwrap();
        assert_eq!(entry_file(id), "entries/00ff10a0b0c0.toml");
        assert_eq!(store_file(id), "store/00ff10a0b0c0");
    }
}

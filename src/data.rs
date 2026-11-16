//! The data repository format: `kumo.toml`, entries and stored content.

pub mod codec;
pub mod entry;
pub mod manifest;
pub mod syntax;

use crate::data::entry::EntryId;

pub const MANIFEST_FILE: &str = "kumo.toml";
pub const ATTRIBUTES_FILE: &str = ".gitattributes";
/// Contents of `.gitattributes` in a new data repository.
pub const ATTRIBUTES_CONTENTS: &str = "store/* binary\n";
pub const ENTRIES_DIR: &str = "entries";
pub const STORE_DIR: &str = "store";
/// The top-level paths kumo writes in the work tree, apart from temporary files.
pub const KUMO_PATHS: [&str; 4] = [MANIFEST_FILE, ATTRIBUTES_FILE, ENTRIES_DIR, STORE_DIR];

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

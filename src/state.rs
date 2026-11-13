//! What this machine last synced: `.git/kumo/state.json`.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::crypto::ContentHash;
use crate::data::entry::EntryId;
use crate::fs::{self, atomic};
use crate::git::CommitId;
use crate::{Error, Result};

/// The recorded state of this machine. A missing file means an empty state.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// Hash of each entry's decrypted content as last written to or read from its home file.
    pub hashes: BTreeMap<EntryId, ContentHash>,
    /// The commit the recorded hashes belong to.
    pub base_commit: Option<CommitId>,
    /// When the last sync finished, in seconds since the Unix epoch.
    pub last_sync: Option<u64>,
}

impl State {
    /// Reads the file at `path`. A missing file gives an empty state; content that does not parse
    /// gives [`Error::CorruptState`].
    pub fn load(path: &Path) -> Result<Self> {
        let Some(bytes) = fs::read_optional(path)? else {
            return Ok(Self::default());
        };
        serde_json::from_slice(&bytes).map_err(|source| Error::CorruptState {
            path: path.to_path_buf(),
            source,
        })
    }

    /// Writes the file with mode 0600. Its directory must already exist.
    pub fn save(&self, path: &Path) -> Result<()> {
        atomic::write_private_in_existing_dir(path, self.to_json().as_bytes())
    }

    /// Moves `base_commit` to `new`, the commit just made on top of `parent`, when the base was
    /// `parent`. Any other base stays.
    pub fn advance_base(&mut self, parent: Option<&CommitId>, new: CommitId) {
        if self.base_commit.as_ref() == parent {
            self.base_commit = Some(new);
        }
    }

    pub fn set_last_sync(&mut self, at: SystemTime) {
        self.last_sync = Some(at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()));
    }

    fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self)
            .expect("ids, hashes, strings and integers always serialize");
        text.push('\n');
        text
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::fs::file_mode;

    const ID: &str = "0123456789ab";
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

    fn state() -> State {
        let mut state = State {
            base_commit: Some(COMMIT.parse().unwrap()),
            ..State::default()
        };
        state
            .hashes
            .insert(ID.parse().unwrap(), ContentHash::of(b""));
        state.set_last_sync(UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        state
    }

    fn write_state_file(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("state.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn writes_the_documented_json() {
        assert_eq!(
            state().to_json(),
            "{\n  \"hashes\": {\n    \"0123456789ab\": \
             \"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855\"\n  },\n  \
             \"base_commit\": \"0123456789abcdef0123456789abcdef01234567\",\n  \
             \"last_sync\": 1700000000\n}\n"
        );
        assert_eq!(
            State::default().to_json(),
            "{\n  \"hashes\": {},\n  \"base_commit\": null,\n  \"last_sync\": null\n}\n"
        );
    }

    #[test]
    fn base_advances_only_from_the_parent() {
        let old: CommitId = COMMIT.parse().unwrap();
        let other: CommitId = "1".repeat(40).parse().unwrap();
        let new: CommitId = "2".repeat(40).parse().unwrap();
        for (base, parent, expected) in [
            (Some(&old), Some(&old), Some(&new)),
            (Some(&other), Some(&old), Some(&other)),
            (None, None, Some(&new)),
            (None, Some(&old), None),
            (Some(&old), None, Some(&old)),
        ] {
            let mut state = State {
                base_commit: base.cloned(),
                ..State::default()
            };
            state.advance_base(parent, new.clone());
            assert_eq!(state.base_commit.as_ref(), expected, "{base:?} {parent:?}");
        }
    }

    #[test]
    fn missing_file_is_an_empty_state() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            State::load(&dir.path().join("state.json")).unwrap(),
            State::default()
        );
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        state().save(&path).unwrap();
        assert_eq!(State::load(&path).unwrap(), state());
        assert_eq!(file_mode(&path), 0o600);
    }

    #[test]
    fn rejects_corrupt_files_with_a_hint() {
        let dir = tempfile::tempdir().unwrap();
        let hash = ContentHash::of(b"").to_string();
        for bad in [
            "not json".to_owned(),
            "{}".to_owned(),
            r#"{"hashes": {}, "extra": 1}"#.to_owned(),
            format!(r#"{{"hashes": {{"{ID}": "{}"}}}}"#, hash.to_uppercase()),
            format!(r#"{{"hashes": {{"{ID}": "{}"}}}}"#, &hash[..8]),
            format!(r#"{{"hashes": {{"0123": "{hash}"}}}}"#),
            r#"{"hashes": {}, "base_commit": "abc123"}"#.to_owned(),
            format!(
                r#"{{"hashes": {{}}, "base_commit": "{}"}}"#,
                COMMIT.to_uppercase()
            ),
        ] {
            let path = write_state_file(dir.path(), &bad);
            let err = State::load(&path).unwrap_err();
            assert!(matches!(err, Error::CorruptState { .. }), "{bad}");
            let message = err.to_string();
            assert!(
                message.contains(&path.display().to_string()) && message.contains("delete"),
                "{message}"
            );
        }
    }

    #[test]
    fn missing_optional_fields_are_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_state_file(dir.path(), r#"{"hashes": {}}"#);
        assert_eq!(State::load(&path).unwrap(), State::default());
    }

    #[test]
    fn read_errors_are_not_reported_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            State::load(dir.path()),
            Err(Error::Io { action: "read", .. })
        ));
    }
}

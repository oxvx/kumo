//! The crate error type. No variant holds a secret or a decrypted value.

use std::path::{Path, PathBuf};

/// Errors returned by the kumo library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported data format {found}; update kumo")]
    UnsupportedFormat { found: i64 },

    #[error("cannot parse {file}")]
    Parse {
        file: &'static str,
        #[source]
        source: toml::de::Error,
    },

    #[error("cannot serialize")]
    Serialize(#[from] toml::ser::Error),

    #[error("invalid kumo.toml: {0}")]
    InvalidMeta(&'static str),

    #[error("invalid entry: {0}")]
    InvalidEntry(&'static str),

    #[error("invalid entry id '{}'", .0.escape_debug())]
    InvalidEntryId(String),

    #[error("invalid path '{}': {reason}", .path.escape_debug())]
    InvalidHomePath { path: String, reason: &'static str },

    #[error("invalid permissions '{}'", .0.escape_debug())]
    InvalidPermissions(String),

    #[error("invalid variable name '{}'", .0.escape_debug())]
    InvalidVarName(String),

    #[error("duplicate secret '{}'", .0.escape_debug())]
    DuplicateSecret(String),

    #[error("unsupported scrypt parameters (log_n {log_n}, r {r}, p {p})")]
    InvalidKdfParams { log_n: u8, r: u32, p: u32 },

    #[error("wrong passphrase")]
    WrongPassphrase,

    #[error("file is not UTF-8 text")]
    NotUtf8,

    #[error("line {line} is not a NAME=value assignment, comment or blank line")]
    UnparseableLine { line: usize },

    #[error("value of '{var}' on line {line} ends inside an open quote")]
    UnclosedQuote { var: String, line: usize },

    #[error("stored content does not match the entry's encryption")]
    EncryptionMismatch,

    #[error("stored content is corrupt, was made with another key or does not match its entry")]
    CorruptStore,

    #[error(
        "encrypted value of '{var}' on line {line} is corrupt, was made with another key or \
         belongs to another entry"
    )]
    CorruptToken { var: String, line: usize },

    #[error("cannot get random bytes from the system")]
    Random(#[source] getrandom::Error),

    #[error("cannot encrypt")]
    Encrypt,

    #[error("cannot {action} '{}'", shown(path))]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("'{}' is locked; another kumo is running", shown(path))]
    Locked { path: PathBuf },

    #[error("'{}' is not a regular file", shown(path))]
    NotAFile { path: PathBuf },

    #[error("too many levels of symbolic links at '{}'", shown(path))]
    SymlinkLoop { path: PathBuf },

    #[error("'{}' does not exist", .path.escape_debug())]
    HomeFileMissing { path: String },

    #[error("'{}' is larger than 10 MiB", .path.escape_debug())]
    HomeFileTooLarge { path: String },

    #[error("'{}' is already tracked", .path.escape_debug())]
    AlreadyTracked { path: String },

    #[error("invalid machine name '{}': {reason}", .name.escape_debug())]
    InvalidMachineName { name: String, reason: &'static str },

    #[error("invalid content hash '{}'", .0.escape_debug())]
    InvalidContentHash(String),

    #[error("'{}' is corrupt; delete it and kumo will rebuild it", shown(path))]
    CorruptState {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("cannot run git; is it installed?")]
    GitSpawn(#[source] std::io::Error),

    /// `stderr` has already been through `git::parse::sanitize_stderr`.
    #[error("git {command} failed ({}){}", exit_text(*code), detail_text(stderr))]
    Git {
        command: &'static str,
        code: Option<i32>,
        stderr: String,
    },

    #[error("unexpected output from git {command}")]
    GitOutput { command: &'static str },

    #[error("invalid git object id '{}'", .0.escape_debug())]
    InvalidObjectId(String),

    #[error(
        "git does not know who you are; run: git config --global user.name \"Your Name\" \
         and git config --global user.email \"you@example.com\""
    )]
    GitIdentityMissing,

    #[error("the data repository is not on a branch")]
    DetachedHead,

    #[error("commit {} is not in the data repository", .0.escape_debug())]
    MissingCommit(String),

    #[error("this machine has no name yet")]
    MachineNotSet,

    #[error("the repository is not a kumo data repository; use an empty repository")]
    NotADataRepo,

    #[error("'{}' already exists", shown(path))]
    DataRepoExists { path: PathBuf },

    #[error("a git {0} is in progress in the data repository; finish or abort it first")]
    OperationInProgress(&'static str),

    #[error(
        "this machine and the remote changed the sealed data key differently; remove the entries \
         added on one machine, or change the passphrase on one machine only"
    )]
    SealedKeyConflict,

    #[error(
        "more than one entry tracks the same file as '{}'; stop tracking all but one of them",
        .path.escape_debug()
    )]
    DuplicateEntry { path: String },

    #[error("'{}' changed during the sync; sync again", .path.escape_debug())]
    HomeFileChanged { path: String },

    #[error("the remote has new changes; sync again")]
    PushRejected,

    #[error("a file in the data repository is larger than 16 MiB")]
    BlobTooLarge,

    #[error("the remote branch shares no history with the data repository")]
    UnrelatedHistories,

    #[error("the merge did not give the expected entries or sealed data key; it was undone")]
    UnexpectedMerge,

    #[error("nothing changed to commit")]
    NothingToCommit,

    #[error("the new passphrase is empty")]
    EmptyPassphrase,

    #[error("the new {0} does not read back")]
    SelfCheckFailed(&'static str),
}

/// A path for a message, with control characters escaped.
fn shown(path: &Path) -> String {
    path.display().to_string().escape_debug().to_string()
}

fn exit_text(code: Option<i32>) -> String {
    code.map_or_else(
        || "killed by a signal".to_owned(),
        |code| format!("exit {code}"),
    )
}

fn detail_text(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

impl Error {
    /// Builds a `map_err` adapter that turns an I/O error on `path` into [`Error::Io`].
    pub(crate) fn io(action: &'static str, path: &Path) -> impl FnOnce(std::io::Error) -> Self {
        let path = path.to_path_buf();
        move |source| Self::Io {
            action,
            path,
            source,
        }
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_in_messages_escape_control_characters() {
        let shown = Error::NotAFile {
            path: PathBuf::from("/a\u{1b}[31m\n"),
        }
        .to_string();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert!(shown.contains(r"/a\u{1b}[31m\n"), "{shown}");
    }
}

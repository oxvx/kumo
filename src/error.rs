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

    #[error("invalid entry id '{0}'")]
    InvalidEntryId(String),

    #[error("invalid path '{path}': {reason}")]
    InvalidHomePath { path: String, reason: &'static str },

    #[error("invalid permissions '{0}'")]
    InvalidPermissions(String),

    #[error("invalid variable name '{0}'")]
    InvalidVarName(String),

    #[error("duplicate secret '{0}'")]
    DuplicateSecret(String),

    #[error("unsupported scrypt parameters (log_n {log_n}, r {r}, p {p})")]
    InvalidKdfParams { log_n: u8, r: u32, p: u32 },

    #[error("wrong passphrase")]
    WrongPassphrase,

    #[error("store keys are required for an encrypted entry")]
    StoreKeysRequired,

    #[error("file is not UTF-8 text")]
    NotUtf8,

    #[error("line {line} is not a NAME=value assignment, comment or blank line")]
    UnparseableLine { line: usize },

    #[error("value of '{var}' on line {line} ends inside an open quote")]
    UnclosedQuote { var: String, line: usize },

    #[error("stored content does not match the entry's encryption")]
    EncryptionMismatch,

    #[error("stored content is corrupt or was encrypted with another key")]
    CorruptStore,

    #[error(
        "encrypted value of '{var}' on line {line} is corrupt or was encrypted with another key"
    )]
    CorruptToken { var: String, line: usize },

    #[error("cannot get random bytes from the system")]
    Random(#[source] getrandom::Error),

    #[error("cannot encrypt")]
    Encrypt,

    #[error("cannot {action} '{}'", .path.display())]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("'{}' is locked; another kumo is running", .path.display())]
    Locked { path: PathBuf },

    #[error("'{}' is not a regular file", .path.display())]
    NotAFile { path: PathBuf },

    #[error("too many levels of symbolic links at '{}'", .path.display())]
    SymlinkLoop { path: PathBuf },

    #[error("invalid machine name '{}': {reason}", .name.escape_debug())]
    InvalidMachineName { name: String, reason: &'static str },

    #[error("invalid content hash '{0}'")]
    InvalidContentHash(String),

    #[error("'{}' is corrupt; delete it and kumo will rebuild it", .path.display())]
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

    #[error("invalid commit id '{0}'")]
    InvalidCommitId(String),

    #[error(
        "git does not know who you are; run: git config --global user.name \"Your Name\" \
         and git config --global user.email \"you@example.com\""
    )]
    GitIdentityMissing,

    #[error("the data repository is not on a branch")]
    DetachedHead,

    #[error("commit {0} is not in the data repository")]
    MissingCommit(String),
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

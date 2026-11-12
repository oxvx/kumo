//! The crate error type. No variant holds a secret or a decrypted value.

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
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

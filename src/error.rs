//! The crate error type. No variant holds a secret or a decrypted value.

use std::fmt::Display;
use std::path::{Path, PathBuf};

/// Bytes in a mebibyte, for sizes in messages.
const MIB: u64 = 1024 * 1024;

/// Bytes in a kibibyte, for sizes in messages.
const KIB: u64 = 1024;

/// Errors returned by the kumo library.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported data format {found}; update kumo")]
    UnsupportedFormat { found: i64 },

    #[error("cannot parse {file}")]
    Parse {
        file: String,
        #[source]
        source: toml::de::Error,
    },

    #[error("cannot serialize to TOML")]
    Serialize(#[from] toml::ser::Error),

    #[error("invalid kumo.toml: {0}")]
    InvalidManifest(&'static str),

    #[error("invalid entry: {0}")]
    InvalidEntry(&'static str),

    #[error("invalid entry id '{}'", shown(.0))]
    InvalidEntryId(String),

    #[error("'{}' in entries/ or store/ is not named for an entry id", shown(.0))]
    InvalidEntryFileName(String),

    #[error("the data repository does not have the layout kumo writes: {reason}")]
    InvalidRepoLayout { reason: &'static str, from: Source },

    #[error(
        "the data repository must contain only kumo.toml, .gitattributes, entries/ and store/; \
         found '{}'",
        shown(name)
    )]
    UnexpectedTopLevel { name: String, from: Source },

    #[error("the data repository's .gitattributes is missing or is not the one kumo writes")]
    InvalidAttributes { from: Source },

    #[error("the data repository cannot have more than {limit} entries")]
    TooManyEntries { limit: usize, from: Source },

    #[error(
        "the stored files of the data repository cannot be larger than {} MiB in total",
        limit / MIB
    )]
    StoreTooLarge { limit: u64, from: Source },

    #[error("invalid path '{}': {reason}", shown(path))]
    InvalidHomePath { path: String, reason: &'static str },

    #[error("invalid permissions '{}'", shown(.0))]
    InvalidPermissions(String),

    #[error("invalid variable name '{}'", shown(.0))]
    InvalidVarName(String),

    #[error("'{}' is listed twice in secrets", shown(.0))]
    DuplicateIdentifier(String),

    #[error("invalid scrypt parameters in kumo.toml (log_n {log_n}, r {r}, p {p})")]
    InvalidKdfParams { log_n: u8, r: u32, p: u32 },

    #[error("wrong passphrase")]
    WrongPassphrase,

    #[error("file is not UTF-8 text")]
    NotUtf8,

    #[error("line {line} is not a NAME=value assignment, comment or blank line")]
    UnparseableLine { line: usize },

    #[error("value of '{identifier}' on line {line} ends inside an open quote")]
    UnclosedQuote { identifier: String, line: usize },

    #[error(
        "value of '{identifier}' on line {line} ends with a backslash, which can join the next \
         line to it"
    )]
    TrailingBackslash { identifier: String, line: usize },

    #[error("cannot encrypt the values of '{}'", shown(path))]
    CannotEncode {
        path: String,
        #[source]
        source: Box<Error>,
    },

    #[error("stored content does not match the entry's encryption")]
    EncryptionMismatch,

    #[error("stored content is corrupt, was made with another key or does not match its entry")]
    CorruptStore,

    #[error(
        "encrypted value of '{identifier}' on line {line} is corrupt, was made with another key \
         or belongs to another entry"
    )]
    CorruptToken { identifier: String, line: usize },

    #[error("cannot get random bytes from the system")]
    Random(#[source] getrandom::Error),

    #[error("cannot encrypt")]
    Encrypt,

    #[error("cannot {action} '{}'", shown(path.display()))]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// `path` is the lock file.
    #[error("another kumo is running; ~/.kumo is locked")]
    Locked { path: PathBuf },

    #[error("'{}' is not a regular file", shown(path.display()))]
    NotAFile { path: PathBuf },

    #[error("too many levels of symbolic links at '{}'", shown(path.display()))]
    SymlinkLoop { path: PathBuf },

    #[error("'{}' does not exist", shown(path))]
    HomeFileMissing { path: String },

    /// `reason` is what the system said, such as `permission denied`.
    #[error("{} cannot be read: {reason}", shown(path))]
    HomeFileUnreadable { path: String, reason: String },

    #[error("'{}' is larger than {} MiB", shown(path), limit / MIB)]
    HomeFileTooLarge { path: String, limit: u64 },

    #[error("'{}' is already tracked", shown(path))]
    AlreadyTracked { path: String },

    #[error("'{}' was chosen twice", shown(path))]
    SelectedTwice { path: String },

    #[error("a file you chose is no longer tracked; check the list and apply again")]
    NotTracked,

    #[error("invalid machine name '{}': {reason}", shown(name))]
    InvalidMachineName { name: String, reason: &'static str },

    #[error("invalid content hash '{}'", shown(.0))]
    InvalidContentHash(String),

    #[error("'{}' is corrupt; delete it and kumo will rebuild it", shown(path.display()))]
    CorruptState {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },

    #[error("cannot run git; is it installed?")]
    GitSpawn(#[source] std::io::Error),

    /// git failed with the message of macOS that the Command Line Tools are not installed.
    #[error("git needs the Command Line Tools, which are not installed")]
    DeveloperToolsMissing,

    /// An external command was not started, or was ended, because kumo is quitting.
    #[error("kumo is quitting; the command was stopped")]
    Quitting,

    /// `stderr` has already been through `git::parse::sanitize_stderr`.
    #[error("git {command} failed ({}){}", exit_text(*code), detail_text(stderr))]
    Git {
        command: &'static str,
        code: Option<i32>,
        stderr: String,
    },

    #[error("unexpected output from git {command}")]
    GitOutput { command: &'static str },

    #[error("invalid git object id '{}'", shown(.0))]
    InvalidObjectId(String),

    #[error(
        "git does not know who you are; run: git config --global user.name \"Your Name\" \
         and git config --global user.email \"you@example.com\""
    )]
    GitIdentityMissing,

    #[error("the data repository is not on a branch")]
    DetachedHead,

    #[error("the HEAD of the remote is not on a branch")]
    RemoteDetachedHead,

    /// `others` are the branches the remote has, at least one.
    #[error(
        "the remote has no branch '{}'; it has {}",
        shown(branch),
        branch_list(others)
    )]
    RemoteBranchMissing { branch: String, others: Vec<String> },

    #[error("this Mac has no name yet")]
    MachineNotSet,

    #[error("the repository is not a kumo data repository; use an empty repository")]
    NotADataRepo,

    #[error("the remote URL holds a user name or token")]
    CredentialsInUrl,

    #[error("the remote repository can be read without signing in")]
    PublicRemote,

    #[error("~/.kumo is not a kumo data repository")]
    LocalNotADataRepo,

    #[error("'{}' already exists", shown(path.display()))]
    DataRepoExists { path: PathBuf },

    #[error("a git {0} is in progress in the data repository; finish or abort it first")]
    OperationInProgress(&'static str),

    #[error("the data repository's branch or commit changed during this operation; try again")]
    HeadMoved,

    /// `add_again` are the paths of the entries this machine added under its own key.
    #[error("this Mac and the remote changed the sealed key differently")]
    SealedKeyConflict { add_again: Vec<String> },

    #[error("the remote changed the sealed key in kumo.toml")]
    RemoteKeyChanged,

    #[error("the remote already has a data key; sync first, then add the file")]
    RemoteHasDataKey,

    #[error(
        "more than one entry tracks the same file as '{}'; stop tracking all but one in Files on \
         a Mac that tracks them, or on this Mac remove the link that makes them one file",
        shown(path)
    )]
    DuplicateEntry { path: String },

    #[error("'{}' changed during the sync; sync again", shown(path))]
    HomeFileChanged { path: String },

    #[error("the remote has new changes; sync again")]
    PushRejected,

    /// `reason` and `stderr` have already been through `git::parse::sanitize_stderr`.
    #[error(
        "the remote refused the push{}{}",
        reason_text(reason),
        detail_text(stderr)
    )]
    PushRefused { reason: String, stderr: String },

    #[error("a file in the data repository is larger than {} MiB", limit / MIB)]
    BlobTooLarge { limit: u64 },

    #[error(
        "the variables chosen for encryption do not fit in one entry file of {} KiB",
        limit / KIB
    )]
    EntryFileTooLarge { limit: u64 },

    #[error("'{}' would be larger than {} MiB once encrypted", shown(path), limit / MIB)]
    EncodedTooLarge { path: String, limit: u64 },

    #[error("the remote branch shares no history with the data repository")]
    UnrelatedHistories,

    #[error("the merge did not give the expected entries or sealed key; it was undone")]
    UnexpectedMerge,

    #[error("nothing changed to commit")]
    NothingToCommit,

    #[error("the new passphrase needs at least {min} characters")]
    PassphraseTooShort { min: usize },

    #[error("the new {0} cannot be read back")]
    SelfCheckFailed(&'static str),

    #[error("invalid version '{}'", shown(.0))]
    InvalidVersion(String),

    /// A program an update needs could not be started.
    #[error("cannot run {program}")]
    ToolSpawn {
        program: &'static str,
        #[source]
        source: std::io::Error,
    },

    /// `reason` has already been through `git::parse::sanitize_stderr`.
    #[error("the download from GitHub failed: {reason}")]
    DownloadFailed { reason: String },

    #[error("GitHub refuses more requests from this network for now")]
    RateLimited,

    #[error("GitHub has no release of kumo")]
    ReleaseNotFound,

    /// The latest release was not installed; the text says what is wrong with it.
    #[error("the latest release of kumo cannot be installed: {0}")]
    BadRelease(&'static str),
}

/// The commit in which a check of the data repository's layout or limits failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// `HEAD` of the data repository on this machine.
    ThisMac,
    /// A commit fetched from the remote.
    Remote,
    /// A commit an operation was about to make, before anything changed: the merge a sync
    /// predicts, or a commit of changed or new files. Only the limits on entries and stores
    /// name it.
    Change,
    /// The merge a sync made, which it has undone.
    Merge,
    /// The merge base of a sync: a commit that this machine and the remote share.
    MergeBase,
}

/// Text for a message, with control characters escaped.
fn shown(text: impl Display) -> String {
    text.to_string().escape_debug().to_string()
}

/// [`first_three`] of `names`, each quoted.
fn branch_list(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("'{}'", shown(n))).collect();
    first_three(&quoted)
}

/// The first three of `names`, then how many more there are.
pub(crate) fn first_three<S: AsRef<str>>(names: &[S]) -> String {
    const NAMED: usize = 3;
    let first: Vec<&str> = names.iter().take(NAMED).map(AsRef::as_ref).collect();
    let first = first.join(", ");
    match names.len().saturating_sub(NAMED) {
        0 => first,
        more => format!("{first} and {more} more"),
    }
}

/// Unicode's bidirectional control characters.
const DIRECTION_MARKS: [char; 12] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
];

/// `text` with control characters other than line breaks, and [`DIRECTION_MARKS`], replaced by
/// `?`.
pub(crate) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if (c.is_control() && c != '\n') || DIRECTION_MARKS.contains(&c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn exit_text(code: Option<i32>) -> String {
    code.map_or_else(
        || "killed by a signal".to_owned(),
        |code| format!("exit {code}"),
    )
}

fn reason_text(reason: &str) -> String {
    if reason.is_empty() {
        String::new()
    } else {
        format!(" ({reason})")
    }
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
    fn the_lock_message_names_the_folder_of_kumo_as_the_user_knows_it() {
        let locked = Error::Locked {
            path: "/h/.kumo/lock".into(),
        };
        assert_eq!(
            locked.to_string(),
            "another kumo is running; ~/.kumo is locked"
        );
    }

    #[test]
    fn a_missing_remote_branch_names_at_most_three_others() {
        let message = |others: &[&str]| {
            let others = others.iter().map(|&name| name.to_owned()).collect();
            let branch = "main".to_owned();
            Error::RemoteBranchMissing { branch, others }.to_string()
        };
        assert_eq!(
            message(&["a", "b/c", "d\u{202e}"]),
            "the remote has no branch 'main'; it has 'a', 'b/c', 'd\\u{202e}'"
        );
        assert_eq!(
            message(&["a", "b", "c", "d", "e"]),
            "the remote has no branch 'main'; it has 'a', 'b', 'c' and 2 more"
        );
    }

    #[test]
    fn printable_text_replaces_control_characters_and_direction_marks() {
        assert_eq!(printable("a\u{1b}[31m\tb\nc"), "a?[31m?b\nc");
        for mark in DIRECTION_MARKS {
            assert_eq!(printable(&format!("x{mark}y")), "x?y");
        }
        assert_eq!(printable("가é\u{301}❤\u{fe0f}"), "가é\u{301}❤\u{fe0f}");
    }

    #[test]
    fn paths_in_messages_escape_control_characters() {
        let message = Error::NotAFile {
            path: PathBuf::from("/a\u{1b}[31m\n"),
        }
        .to_string();
        assert!(!message.chars().any(char::is_control), "{message:?}");
        assert!(message.contains(r"/a\u{1b}[31m\n"), "{message}");
        let message = Error::HomeFileMissing {
            path: "~/a\u{1b}".to_owned(),
        }
        .to_string();
        assert!(message.contains(r"~/a\u{1b}"), "{message}");
    }

    #[test]
    fn a_refused_push_names_the_reason_and_the_remote_lines_it_has() {
        let refused = |reason: &str, stderr: &str| {
            Error::PushRefused {
                reason: reason.to_owned(),
                stderr: stderr.to_owned(),
            }
            .to_string()
        };
        assert_eq!(
            refused("pre-receive hook declined", "remote: closed"),
            "the remote refused the push (pre-receive hook declined): remote: closed"
        );
        assert_eq!(
            refused("pre-receive hook declined", ""),
            "the remote refused the push (pre-receive hook declined)"
        );
        assert_eq!(refused("", ""), "the remote refused the push");
    }

    #[test]
    fn sizes_are_shown_in_mebibytes() {
        let message = Error::BlobTooLarge { limit: 16 * MIB }.to_string();
        assert!(message.contains("16 MiB"), "{message}");
        let message = Error::EncodedTooLarge {
            path: "~/.env".to_owned(),
            limit: 16 * MIB,
        }
        .to_string();
        assert_eq!(
            message,
            "'~/.env' would be larger than 16 MiB once encrypted"
        );
        let message = Error::EntryFileTooLarge { limit: 64 * KIB }.to_string();
        assert!(message.ends_with("one entry file of 64 KiB"), "{message}");
        let message = Error::StoreTooLarge {
            limit: 256 * MIB,
            from: Source::Remote,
        }
        .to_string();
        assert!(message.contains("256 MiB"), "{message}");
    }

    #[test]
    fn an_unexpected_top_level_name_is_escaped() {
        let message = Error::UnexpectedTopLevel {
            name: "README\u{1b}".to_owned(),
            from: Source::Remote,
        }
        .to_string();
        assert!(message.ends_with(r"found 'README\u{1b}'"), "{message}");
    }
}

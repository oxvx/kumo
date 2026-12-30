//! Helpers the tests of the terminal interface share.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use zeroize::Zeroizing;

use crate::data::entry::{Encryption, Entry, EntryId};
use crate::data::syntax::dotenv::OpenEnd;
use crate::data::syntax::{Secrets, Syntax};
use crate::fs::home::HomePath;
use crate::ops::convert::{Converted, Inspection};
use crate::ops::files::{FileRow, FileState, Group, Scan, Variable, Variables};
use crate::sync::safety::{Commented, SecretWarning};
use crate::sync::{Choice, Conflict, ConflictKind, RepoStatus, Resolved, SyncPlan, Version};
use crate::tui::Event;
use crate::tui::app::{App, Note, SettingsInfo};
use crate::tui::theme;
use crate::tui::worker::{Done, FromWorker, Outcome, StatusRead};

pub(crate) fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub(crate) fn ch(c: char) -> Event {
    key(KeyCode::Char(c))
}

pub(crate) fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

pub(crate) fn alt(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT))
}

/// `text` pasted in the terminal.
pub(crate) fn paste(text: &str) -> Event {
    Event::Paste(Zeroizing::new(text.to_owned()))
}

/// The id of the tracked `~/.zshrc` of [`file_rows`].
pub(crate) fn tracked_id() -> EntryId {
    "000000000001".parse().unwrap()
}

pub(crate) fn file_row(rel: &str, group: Group, state: FileState) -> FileRow {
    FileRow {
        group,
        path: format!("~/{rel}").parse().unwrap(),
        state,
    }
}

/// A file that can be added, with `names` that look like secrets, and that assigns no variables.
pub(crate) fn addable(names: &[&str]) -> FileState {
    FileState::Addable(Scan {
        warning: SecretWarning {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            ..SecretWarning::default()
        },
        commented: Commented::default(),
        variables: Variables::Offered(Vec::new()),
    })
}

/// A dotenv file that can be added, assigning each of `variables` as `(name, suggested,
/// open_quote)`; the suggested names are those that look like secrets.
pub(crate) fn dotenv(variables: &[(&str, bool, bool)]) -> FileState {
    FileState::Addable(dotenv_scan(variables))
}

/// A dotenv file that can be added, holding a private key and assigning each of `variables`, as
/// for [`dotenv`].
pub(crate) fn private_key_dotenv(variables: &[(&str, bool, bool)]) -> FileState {
    let mut scan = dotenv_scan(variables);
    scan.warning.private_key = true;
    FileState::Addable(scan)
}

/// A dotenv file that can be added, assigning `n` variables named `V00`, `V01` and so on, none
/// suggested and none with an unclosed quote.
pub(crate) fn numbered_dotenv(n: usize) -> FileState {
    let names: Vec<String> = (0..n).map(|at| format!("V{at:02}")).collect();
    let variables: Vec<(&str, bool, bool)> = names
        .iter()
        .map(|name| (name.as_str(), false, false))
        .collect();
    dotenv(&variables)
}

/// The scan of a dotenv file assigning each of `variables`, as for [`dotenv`].
fn dotenv_scan(variables: &[(&str, bool, bool)]) -> Scan {
    Scan {
        warning: SecretWarning {
            names: variables
                .iter()
                .filter(|(_, suggested, _)| *suggested)
                .map(|(name, ..)| (*name).to_owned())
                .collect(),
            ..SecretWarning::default()
        },
        commented: Commented::default(),
        variables: Variables::Offered(
            variables
                .iter()
                .map(|&(name, suggested, open_quote)| Variable {
                    name: name.to_owned(),
                    suggested,
                    open_end: open_quote.then_some(OpenEnd::Quote),
                })
                .collect(),
        ),
    }
}

/// `~/.env` assigning `PORT`, then `API_TOKEN` and `DB_URL`, which look like secrets, then
/// `NOTE` with an unclosed quote.
pub(crate) fn env_file() -> FileState {
    FileState::Addable(env_scan())
}

/// The scan of [`env_file`].
fn env_scan() -> Scan {
    dotenv_scan(&[
        ("PORT", false, false),
        ("API_TOKEN", true, false),
        ("DB_URL", true, false),
        ("NOTE", false, true),
    ])
}

/// The id of the tracked `~/.env` of [`listing_tracked_env`].
pub(crate) fn env_id() -> EntryId {
    "000000000003".parse().unwrap()
}

/// An app on the Files list of `~/.env` tracked with `encryption`, with no notes left.
pub(crate) fn listing_tracked_env(encryption: Encryption) -> App {
    listing(vec![file_row(
        ".env",
        Group::Other,
        FileState::Tracked {
            id: env_id(),
            encryption,
        },
    )])
}

/// What reading `~/.env` stored with `encryption` finds: the variables and warning of
/// [`env_file`].
pub(crate) fn env_inspection(encryption: Encryption) -> Inspection {
    Inspection {
        id: env_id(),
        path: path("~/.env"),
        encryption,
        scan: env_scan(),
    }
}

/// What changing the encryption of `~/.env` from `from` to `to` returns.
pub(crate) fn env_converted(from: Encryption, to: Encryption) -> Converted {
    Converted {
        id: env_id(),
        path: path("~/.env"),
        from,
        to,
    }
}

/// Values encryption of the dotenv `names`.
pub(crate) fn values(names: &[&str]) -> Encryption {
    let names = names.iter().map(|name| (*name).to_owned()).collect();
    Encryption::Values(Secrets::new(Syntax::Dotenv, names).unwrap())
}

/// `~/.zshrc` tracked, `~/.gitconfig` with a token, and a typed path `~/.nope` that is missing.
pub(crate) fn file_rows() -> Vec<FileRow> {
    vec![
        file_row(
            ".zshrc",
            Group::Shell,
            FileState::Tracked {
                id: tracked_id(),
                encryption: Encryption::File,
            },
        ),
        file_row(".gitconfig", Group::Git, addable(&["token"])),
        file_row(".nope", Group::Other, FileState::Missing),
    ]
}

pub(crate) fn done(outcome: Outcome, status: Option<RepoStatus>) -> Event {
    Event::from(FromWorker::Done(Done {
        outcome,
        status: status.map_or(StatusRead::NotOpen, StatusRead::Read),
    }))
}

/// [`done`] for a data repository that is open as `Mac` but whose status could not be read.
pub(crate) fn done_status_unread(outcome: Outcome) -> Event {
    Event::from(FromWorker::Done(Done {
        outcome,
        status: StatusRead::Unread {
            machine_name: "Mac".parse().unwrap(),
        },
    }))
}

/// A new app offering `machine_suggestion`, in the default theme.
pub(crate) fn app(machine_suggestion: &str) -> App {
    let info = SettingsInfo {
        repo: "/h/.kumo/repo".into(),
        config: "/h/.kumo/config.toml".into(),
        exe: None,
    };
    App::new(machine_suggestion.to_owned(), theme::DEFAULT, info)
}

/// An app whose data repository is open with `status`, on the menu.
pub(crate) fn on_menu(status: Option<RepoStatus>) -> App {
    let mut app = app("Mac");
    app.start();
    let opened = Outcome::Opened {
        merge_undone: false,
    };
    app.update(done(opened, status));
    app
}

/// An app on the Files list of `rows`, with no notes left.
pub(crate) fn listing(rows: Vec<FileRow>) -> App {
    let mut app = on_menu(None);
    app.update(ch('f'));
    app.update(done(Outcome::Files(rows), None));
    assert_eq!(app.take_notes(), [Note::Banner]);
    app
}

/// A conflict at `~/.zshrc` whose versions hold `mine` and `theirs`; `None` is a removed side.
/// It has no home file to show in place of a removed version.
pub(crate) fn conflict(kind: ConflictKind, mine: Option<&[u8]>, theirs: Option<&[u8]>) -> Conflict {
    let version = |bytes: &[u8]| Version {
        entry: Entry {
            path: "~/.zshrc".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: Encryption::File,
        },
        bytes: bytes.to_vec(),
    };
    Conflict {
        kind,
        mine: mine.map(version),
        theirs: theirs.map(version),
        first_sync: false,
        home_file: None,
    }
}

pub(crate) fn path(p: &str) -> HomePath {
    p.parse().unwrap()
}

/// `rel`, a conflict of `kind`, resolved with `choice`, removed or not.
fn resolved(rel: &str, kind: ConflictKind, choice: Choice, removed: bool) -> Resolved {
    Resolved {
        path: path(rel),
        kind,
        choice,
        removed,
    }
}

/// Resolves `~/.a`, a repository conflict, with this machine's version; `~/.b`, a home conflict,
/// with the synced version; and `~/.d`, a repository conflict, with the remote's, which removed it.
pub(crate) fn resolving_plan() -> SyncPlan {
    SyncPlan {
        send: vec![path("~/.a")],
        receive: vec![path("~/.b"), path("~/.c")],
        forget: vec![path("~/.d"), path("~/.e")],
        resolved: vec![
            resolved("~/.a", ConflictKind::Repository, Choice::Mine, false),
            resolved("~/.b", ConflictKind::Home, Choice::Theirs, false),
            resolved("~/.d", ConflictKind::Repository, Choice::Theirs, true),
        ],
        ..Default::default()
    }
}

//! Helpers the tests of the terminal interface share.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::data::entry::{Encryption, Entry, EntryId};
use crate::fs::home::HomePath;
use crate::ops::files::{FileRow, FileState, Group, Scan, Variables};
use crate::sync::safety::SecretWarning;
use crate::sync::{Choice, Conflict, ConflictKind, RepoStatus, Resolved, SyncPlan, Version};
use crate::tui::Event;
use crate::tui::app::{App, Note};
use crate::tui::worker::{Done, FromWorker, Outcome};

pub(crate) fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

pub(crate) fn ch(c: char) -> Event {
    key(KeyCode::Char(c))
}

pub(crate) fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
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
            private_key: false,
        },
        variables: Variables::Offered(Vec::new()),
    })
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
    Event::Worker(FromWorker::Done(Done { outcome, status }))
}

/// An app whose data repository is open with `status`, on the menu.
pub(crate) fn on_menu(status: Option<RepoStatus>) -> App {
    let mut app = App::new("Mac".to_owned());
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
    }
}

pub(crate) fn path(p: &str) -> HomePath {
    p.parse().unwrap()
}

/// `rel`, a conflict of `kind`, resolved with `choice`, removed or copied to `backup`.
fn resolved(
    rel: &str,
    kind: ConflictKind,
    choice: Choice,
    removed: bool,
    backup: Option<&str>,
) -> Resolved {
    Resolved {
        path: path(rel),
        kind,
        choice,
        removed,
        backup: backup.map(path),
    }
}

/// Resolves `~/.a`, a repository conflict, with this Mac's version; `~/.b`, a home conflict, with
/// the synced version after copying this Mac's file; and `~/.d`, a repository conflict, with the
/// remote's, which removed it.
pub(crate) fn resolving_plan() -> SyncPlan {
    SyncPlan {
        send: vec![path("~/.a")],
        receive: vec![path("~/.b"), path("~/.c")],
        forget: vec![path("~/.d"), path("~/.e")],
        resolved: vec![
            resolved("~/.a", ConflictKind::Repository, Choice::Mine, false, None),
            resolved(
                "~/.b",
                ConflictKind::Home,
                Choice::Theirs,
                false,
                Some("~/.b.kumo-mine"),
            ),
            resolved("~/.d", ConflictKind::Repository, Choice::Theirs, true, None),
        ],
        ..Default::default()
    }
}

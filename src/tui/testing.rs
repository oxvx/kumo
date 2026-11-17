//! Helpers the tests of the terminal interface share.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::data::entry::{Encryption, EntryId};
use crate::ops::files::{FileRow, FileState, Group};
use crate::sync::RepoStatus;
use crate::sync::safety::SecretWarning;
use crate::tui::Event;
use crate::tui::app::{App, Note};
use crate::tui::worker::{Done, FromWorker, Outcome};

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

/// A file that can be added, assigning `names` that look secret.
pub(crate) fn addable(names: &[&str]) -> FileState {
    FileState::Addable {
        warning: SecretWarning {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            private_key: false,
        },
    }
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
    app.update(Event::Key(KeyEvent::new(
        KeyCode::Char('f'),
        KeyModifiers::NONE,
    )));
    app.update(done(Outcome::Files(rows), None));
    assert_eq!(app.take_notes(), [Note::Banner]);
    app
}

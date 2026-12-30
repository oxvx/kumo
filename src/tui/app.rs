//! The state of the interface and how each event changes it. Nothing here touches the terminal,
//! the engine or the clock: [`App::update`] only returns the [`Effect`] the event loop carries out,
//! and keeps the [`Note`]s it prints above the live area.

mod convert;
mod diff;
mod files;
mod report;
mod settings;

use std::path::PathBuf;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(crate) use convert::Converting;
pub(crate) use diff::{DiffKind, DiffLine};
pub(crate) use files::{
    EncryptionChoice, FileList, Item, LIST_LINES, ListLine, Panel, ValuePicker, window,
};
pub(crate) use report::Report;
pub(crate) use settings::SettingsItem;

use crate::Error;
use crate::config::{Appearance, MachineName};
use crate::data::entry::Encryption;
use crate::error::printable;
use crate::fs::home::HomePath;
use crate::git::parse::redact_remote_url;
use crate::ops::files::FileState;
use crate::sync::{Choice, ConflictKind, MIN_PASSPHRASE_CHARS, RepoStatus, SyncOutcome};
use crate::tui::Event;
use crate::tui::input::{Edit, Pasted, SecretInput, TextInput, is_modified_char};
use crate::tui::wording::{
    APPLY_QUESTION, REMOVE_QUESTION, SYNC_QUESTION, SYNCING, THEMES, choice_label, masked,
    secret_paste_cut, text_paste_cut, theme_label,
};
use crate::tui::worker::{Answer, Done, FromWorker, Job, Outcome, Question, StatusRead};
use crate::update::install::Updated;
use crate::update::{Newer, VERSION, Version};

/// What the event loop does after an event.
#[derive(Debug)]
pub(crate) enum Effect {
    Run(Job),
    Answer(Answer),
    Quit,
    /// Quits without waiting for the worker's step to end.
    ForceQuit,
    /// Quits and starts this program, the updated kumo.
    Restart(PathBuf),
    /// Records that the user skips this version of kumo.
    SkipVersion(Version),
}

/// A finished part of the conversation, printed above the live area and kept in the terminal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Note {
    /// The cloud with the name, the version, a tagline and the data repository, printed once at
    /// start.
    Banner,
    /// The start of a step, such as a sync.
    Heading(&'static str),
    /// A question and what the user entered.
    Entered {
        label: &'static str,
        value: String,
    },
    Done(String),
    Failed(String),
    /// A line under the note before it, such as a path.
    Detail(String),
    Hint(&'static str),
    Info(String),
    /// Something the user should know, such as secrets the remote can read.
    Warning(String),
    /// How the two versions of a conflicting file differ.
    Diff(Vec<DiffLine>),
}

impl Note {
    fn entered(label: &'static str, value: impl Into<String>) -> Self {
        Self::Entered {
            label,
            value: value.into(),
        }
    }
}

/// The job the worker is running, with what the screen that started it needs back.
#[derive(Debug)]
enum Task {
    Open,
    FirstRun(FirstRunForm),
    NameMachine,
    Sync,
    /// Lists the files for the Files list, opened from the menu.
    OpenFiles,
    /// Lists the files again while the Files list is on the screen.
    ReadFiles(Reread),
    /// Applies the marked files of the list, which comes back when the user cancels or the apply
    /// fails.
    ApplyFiles(Box<FileList>),
    /// Reads the tracked item under the cursor of the list to change its encryption to `to`. The
    /// list comes back when the job ends.
    Inspect {
        list: Box<FileList>,
        to: EncryptionChoice,
    },
    /// Changes the encryption of one tracked file of the list, which comes back when the user
    /// cancels or the change fails.
    Convert(Box<FileList>),
    /// Saves the new name of this Mac.
    Rename(MachineName),
    /// Saves the theme already in use; `previous` is used again when the save fails.
    SetTheme {
        previous: Appearance,
    },
    /// Updates kumo. `from_stopped` when it was chosen on [`Screen::Stopped`], which comes back
    /// unless kumo restarts.
    Update {
        from_stopped: bool,
    },
}

/// Why the files are listed again under the Files list.
#[derive(Debug)]
enum Reread {
    /// A path was typed in; the cursor is pointed at it once the files are listed.
    Typed(HomePath),
    /// Applying the marked files, reading a file to change its encryption, or changing it failed.
    /// `esc_pressed` is set when Esc is pressed while the files are listed; that Esc is applied
    /// to the list once the listing ends.
    AfterFailure { esc_pressed: bool },
}

impl Task {
    fn label(&self) -> &'static str {
        match self {
            Self::Open => "Opening the data repository…",
            Self::FirstRun(_) => "Cloning the remote…",
            Self::NameMachine | Self::Rename(_) => "Saving the machine name…",
            Self::SetTheme { .. } => "Saving the theme…",
            Self::Sync => SYNCING,
            Self::OpenFiles | Self::ReadFiles(_) => "Reading your files…",
            Self::ApplyFiles(_) => "Applying the changes…",
            Self::Inspect { .. } => "Reading the file…",
            Self::Convert(_) => "Changing the encryption…",
            Self::Update { .. } => "Updating kumo…",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuItem {
    Sync,
    Files,
    Settings,
    Update,
    Quit,
}

impl MenuItem {
    pub(crate) const ALL: [Self; 5] = [
        Self::Sync,
        Self::Files,
        Self::Settings,
        Self::Update,
        Self::Quit,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sync => "Sync",
            Self::Files => "Files",
            Self::Settings => "Settings",
            Self::Update => "Update",
            Self::Quit => "Quit",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Sync => "Send and receive files with your other Macs",
            Self::Files => "Choose the files kumo syncs",
            Self::Settings => "Rename this Mac, change colors and see where kumo keeps its files",
            Self::Update => "Install the latest version of kumo",
            Self::Quit => "Leave kumo",
        }
    }

    /// The item `steps` to the right, wrapping around.
    fn shifted(self, steps: usize) -> Self {
        let at = Self::ALL.iter().position(|&item| item == self).unwrap_or(0);
        Self::ALL[(at + steps) % Self::ALL.len()]
    }

    fn next(self) -> Self {
        self.shifted(1)
    }

    fn prev(self) -> Self {
        self.shifted(Self::ALL.len() - 1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FirstRunField {
    Url,
    MachineName,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FirstRunForm {
    pub(crate) url: TextInput,
    pub(crate) machine_name: TextInput,
    pub(crate) focus: FirstRunField,
}

impl FirstRunForm {
    /// The field with the focus.
    pub(crate) fn focused(&self) -> &TextInput {
        match self.focus {
            FirstRunField::Url => &self.url,
            FirstRunField::MachineName => &self.machine_name,
        }
    }

    fn focused_mut(&mut self) -> &mut TextInput {
        match self.focus {
            FirstRunField::Url => &mut self.url,
            FirstRunField::MachineName => &mut self.machine_name,
        }
    }
}

/// A question from the engine being answered.
#[derive(Debug)]
pub(crate) enum Ask {
    Passphrase {
        input: SecretInput,
    },
    /// The new passphrase is typed in `first`, then again in `second`.
    NewPassphrase {
        first: SecretInput,
        second: SecretInput,
        confirming: bool,
    },
    Confirm,
    /// Which version of the conflicting entry at `path`, a conflict of `kind`, to keep;
    /// `first_sync` as in [`Conflict`](crate::sync::Conflict).
    Choose {
        path: HomePath,
        kind: ConflictKind,
        first_sync: bool,
    },
    /// Only `y` agrees: Enter also submits the form before this question.
    RemoveFiles,
}

impl Ask {
    /// `question` with nothing entered yet.
    fn of(question: &Question) -> Self {
        match question {
            Question::Passphrase { .. } => Self::Passphrase {
                input: SecretInput::default(),
            },
            Question::NewPassphrase => Self::NewPassphrase {
                first: SecretInput::default(),
                second: SecretInput::default(),
                confirming: false,
            },
            Question::Confirm(_) => Self::Confirm,
            Question::Choose(conflict) => Self::Choose {
                path: conflict.path().clone(),
                kind: conflict.kind,
                first_sync: conflict.first_sync,
            },
            Question::RemoveFiles(_) => Self::RemoveFiles,
        }
    }

    /// The text of a question that `n` declines.
    fn yes_or_no(&self) -> Option<&'static str> {
        match self {
            Self::Confirm => Some(SYNC_QUESTION),
            Self::RemoveFiles => Some(REMOVE_QUESTION),
            Self::Passphrase { .. } | Self::NewPassphrase { .. } | Self::Choose { .. } => None,
        }
    }

    fn cancel(&self) -> Answer {
        match self {
            Self::Passphrase { .. } => Answer::Passphrase(None),
            Self::NewPassphrase { .. } => Answer::NewPassphrase(None),
            Self::Confirm => Answer::Confirm(false),
            Self::Choose { .. } => Answer::Choose(None),
            Self::RemoveFiles => Answer::RemoveFiles(false),
        }
    }
}

/// What the live area at the bottom shows.
#[derive(Debug)]
pub(crate) enum Screen {
    /// The worker is running a step; the label says which.
    Busy(&'static str),
    Ask(Ask),
    /// The theme picker that starts the first run, with the cursor on this theme, which is the
    /// theme in use.
    FirstRunTheme(Appearance),
    FirstRun(FirstRunForm),
    NameMachine(TextInput),
    Menu(MenuItem),
    /// The files to mark. Keys other than Ctrl-C are ignored while the files are read again,
    /// except the Esc [`App::on_files_key`] keeps while the files are listed again after a failed
    /// apply, read or change ([`Reread::AfterFailure`]).
    Files(Box<FileList>),
    /// Asks whether to apply the marked files.
    ConfirmFiles(Box<FileList>),
    /// The value picker of the tracked file under the cursor of the list, opened on the variables
    /// the file was read with.
    ChooseValues(Box<Converting>),
    /// Asks whether to change the encryption of the tracked file read to this encryption.
    ConfirmConvert(Box<Converting>, Encryption),
    /// The settings of this Mac, with the cursor on this item. Keys other than Ctrl-C are ignored
    /// while a setting is saved.
    Settings(SettingsItem),
    /// The new name of this Mac being typed.
    Rename(TextInput),
    /// The theme picker of Settings, with the cursor on this theme.
    SettingsTheme(Appearance),
    /// Opening the data repository or saving the machine name failed. `r` opens it again; `q` or
    /// Esc quits. `u` updates kumo when `update`, which is set when the data repository is in a
    /// format this build does not support.
    Stopped {
        update: bool,
    },
    /// Asks whether to update to this version, before the menu is first shown. Enter and the keys
    /// that start a job on the menu are ignored, except `u`.
    UpdateOffer(Version),
}

/// Where this machine keeps kumo's files, shown in Settings.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct SettingsInfo {
    /// The data repository.
    pub(crate) repo: PathBuf,
    pub(crate) config: PathBuf,
    /// The running kumo program, when it could be found.
    pub(crate) exe: Option<PathBuf>,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is true or false whatever the others are"
)]
pub(crate) struct App {
    screen: Screen,
    task: Option<Task>,
    /// The status after the last job that had the data repository open.
    status: StatusRead,
    /// The theme the screens are drawn in.
    appearance: Appearance,
    info: SettingsInfo,
    /// Ctrl-C was pressed while the worker was busy.
    quitting: bool,
    /// The worker is running a command that uses the network or a command of an update.
    network: bool,
    machine_suggestion: String,
    notes: Vec<Note>,
    /// The "Files" heading is noted since Files was last chosen in the menu.
    files_heading_noted: bool,
    /// The "Settings" heading is noted since Settings was last chosen in the menu.
    settings_heading_noted: bool,
    /// A version above this build's. `ask` until the question about it has been shown.
    newer: Option<Newer>,
}

impl App {
    /// `machine_suggestion` fills the machine name field of the first-run and name screens.
    pub(crate) fn new(
        machine_suggestion: String,
        appearance: Appearance,
        info: SettingsInfo,
    ) -> Self {
        Self {
            screen: Screen::Busy(""),
            task: None,
            status: StatusRead::NotOpen,
            appearance,
            info,
            quitting: false,
            network: false,
            machine_suggestion,
            notes: vec![Note::Banner],
            files_heading_noted: false,
            settings_heading_noted: false,
            newer: None,
        }
    }

    /// The same app, with the newer version the last check found.
    #[must_use]
    pub(crate) fn with_newer(mut self, newer: Option<Newer>) -> Self {
        self.newer = newer;
        self
    }

    /// Whether a version above this build's is known.
    pub(crate) fn update_available(&self) -> bool {
        self.newer.is_some()
    }

    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(crate) fn appearance(&self) -> Appearance {
        self.appearance
    }

    pub(crate) fn info(&self) -> &SettingsInfo {
        &self.info
    }

    pub(crate) fn status(&self) -> Option<&RepoStatus> {
        match &self.status {
            StatusRead::Read(status) => Some(status),
            StatusRead::NotOpen | StatusRead::Unread { .. } => None,
        }
    }

    /// The status as the last job that opened the data repository read it.
    pub(crate) fn status_read(&self) -> &StatusRead {
        &self.status
    }

    /// Whether the user is setting up kumo: on the screens of the first run and while its job runs.
    pub(crate) fn in_first_run(&self) -> bool {
        matches!(self.screen, Screen::FirstRunTheme(_) | Screen::FirstRun(_))
            || matches!(self.task, Some(Task::FirstRun(_)))
    }

    /// This machine's name, once a job has opened the data repository.
    pub(crate) fn machine_name(&self) -> Option<&MachineName> {
        match &self.status {
            StatusRead::Read(status) => Some(&status.machine_name),
            StatusRead::Unread { machine_name } => Some(machine_name),
            StatusRead::NotOpen => None,
        }
    }

    /// The label of the worker's job while one runs.
    pub(crate) fn running_label(&self) -> Option<&'static str> {
        self.task.as_ref().map(Task::label)
    }

    /// Whether the worker is running a command that a forced quit stops, as [`Event::Network`] last
    /// told.
    pub(crate) fn network(&self) -> bool {
        self.network
    }

    /// Whether to show that pressing Ctrl-C twice quits: while such a command runs, until Ctrl-C
    /// is pressed.
    pub(crate) fn offers_forced_quit(&self) -> bool {
        self.network && !self.quitting
    }

    /// The notes added since the last call, oldest first.
    pub(crate) fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    pub(crate) fn start(&mut self) -> Effect {
        self.screen = Screen::Busy(Task::Open.label());
        self.run(Task::Open, Job::Open)
    }

    pub(crate) fn update(&mut self, event: Event) -> Option<Effect> {
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Paste(text) => {
                self.on_paste(&text);
                None
            }
            Event::Worker(event) => match *event {
                FromWorker::Ask(question) => self.on_question(&question),
                FromWorker::VisibilityUnknown => {
                    self.note(Note::Warning(report::VISIBILITY_UNKNOWN.to_owned()));
                    None
                }
                FromWorker::Done(done) => self.on_done(done),
            },
            Event::Resize => None,
            Event::Network(active) => {
                self.network = active;
                None
            }
        }
    }

    fn note(&mut self, note: Note) {
        self.notes.push(note);
    }

    fn note_all(&mut self, notes: impl IntoIterator<Item = Note>) {
        self.notes.extend(notes);
    }

    fn note_report(&mut self, report: Report) {
        self.note_all(report.into_notes());
    }

    /// Starts `job` on the worker, with `task` waiting for its end.
    fn run(&mut self, task: Task, job: Job) -> Effect {
        self.task = Some(task);
        Effect::Run(job)
    }

    /// Starts `job` with the busy screen of `task`.
    fn begin(&mut self, task: Task, job: Job) -> (Screen, Option<Effect>) {
        let label = task.label();
        (Screen::Busy(label), Some(self.run(task, job)))
    }

    /// The current screen, leaving an empty busy screen until the caller sets the next one.
    fn take_screen(&mut self) -> Screen {
        std::mem::replace(&mut self.screen, Screen::Busy(""))
    }

    fn quit(&mut self) -> Option<Effect> {
        if self.task.is_none() {
            return Some(Effect::Quit);
        }
        if self.quitting {
            return Some(Effect::ForceQuit);
        }
        self.quitting = true;
        self.note(Note::Hint(
            "kumo quits when this step ends. Press Ctrl-C again to quit now.",
        ));
        match &self.screen {
            Screen::Ask(ask) => {
                let answer = ask.cancel();
                self.screen = Screen::Busy("Quitting…");
                Some(Effect::Answer(answer))
            }
            _ => None,
        }
    }

    fn on_question(&mut self, question: &Question) -> Option<Effect> {
        let ask = Ask::of(question);
        if self.quitting {
            return Some(Effect::Answer(ask.cancel()));
        }
        match question {
            Question::Passphrase { retry: false } => {}
            Question::Passphrase { retry: true } => {
                self.note(Note::Failed("Wrong passphrase. Try again.".to_owned()));
            }
            Question::NewPassphrase => self.note(Note::Info(format!(
                "The first file needs a new passphrase. Every Mac asks for it, and it cannot be \
                 recovered. Use at least {MIN_PASSPHRASE_CHARS} characters."
            ))),
            Question::Confirm(plan) => self.note_all(report::plan_notes(plan)),
            Question::Choose(conflict) => self.note_all(report::conflict_notes(conflict)),
            Question::RemoveFiles(files) => self.note_all(report::remove_notes(files)),
        }
        self.screen = Screen::Ask(ask);
        None
    }

    fn on_done(&mut self, done: Done) -> Option<Effect> {
        if !matches!(done.status, StatusRead::NotOpen) {
            self.status = done.status;
        }
        let task = self.task.take()?;
        let (screen, effect) = match task {
            Task::OpenFiles
            | Task::ReadFiles(_)
            | Task::ApplyFiles(_)
            | Task::Inspect { .. }
            | Task::Convert(_) => self.on_files_done(task, done.outcome),
            Task::Update { from_stopped } => self.on_update_done(from_stopped, done.outcome),
            task => (self.on_repo_done(task, done.outcome), None),
        };
        self.screen = screen;
        if self.quitting {
            Some(Effect::Quit)
        } else {
            effect
        }
    }

    /// The screen after opening, setting up or syncing the data repository.
    fn on_repo_done(&mut self, task: Task, outcome: Outcome) -> Screen {
        match (task, outcome) {
            (Task::Open | Task::NameMachine, Outcome::NoDataRepo) => {
                self.note(Note::Heading("Set up kumo on this Mac"));
                Screen::FirstRunTheme(self.appearance)
            }
            (Task::FirstRun(_), Outcome::Opened { .. }) => {
                self.note(Note::Done("Cloned into ~/.kumo.".to_owned()));
                Screen::Menu(MenuItem::Sync)
            }
            (_, Outcome::Opened { merge_undone }) => {
                if merge_undone {
                    self.note(Note::Info(
                        "An unfinished merge from an earlier sync was undone.".to_owned(),
                    ));
                }
                match &mut self.newer {
                    Some(newer) if newer.ask => {
                        newer.ask = false;
                        Screen::UpdateOffer(newer.version)
                    }
                    _ => Screen::Menu(MenuItem::Sync),
                }
            }
            (Task::Open, Outcome::Failed(Error::MachineNotSet)) => {
                self.note(Note::Heading("This Mac has no name yet"));
                Screen::NameMachine(TextInput::new(&self.machine_suggestion))
            }
            (task @ (Task::Open | Task::NameMachine), Outcome::Failed(e)) => {
                if matches!(task, Task::Open) {
                    self.note(Note::Heading("Open ~/.kumo"));
                }
                self.note_report(Report::from_open_error(&e));
                Screen::Stopped {
                    update: matches!(e, Error::UnsupportedFormat { .. }),
                }
            }
            (Task::FirstRun(mut form), Outcome::Failed(e)) => {
                self.note_report(Report::from_first_run_error(&e));
                if matches!(e, Error::UnsupportedFormat { .. }) {
                    self.note(Note::Detail(report::INSTALL_COMMAND.to_owned()));
                }
                if matches!(e, Error::CredentialsInUrl) {
                    form.url = TextInput::default();
                }
                if matches!(e, Error::CredentialsInUrl | Error::NotADataRepo) {
                    form.focus = FirstRunField::Url;
                }
                Screen::FirstRun(form)
            }
            (Task::FirstRun(form), Outcome::Cancelled) => {
                self.note(Note::Info(report::CANCELLED.to_owned()));
                Screen::FirstRun(form)
            }
            (Task::Sync, Outcome::Synced(SyncOutcome::Cancelled)) => {
                self.note(Note::Info(report::CANCELLED.to_owned()));
                Screen::Menu(MenuItem::Sync)
            }
            (Task::Sync, Outcome::Synced(outcome)) => {
                self.note_report(Report::from_sync(&outcome));
                Screen::Menu(MenuItem::Sync)
            }
            (Task::Sync, Outcome::Failed(e)) => {
                self.note_report(Report::from_error(&e));
                Screen::Menu(MenuItem::Sync)
            }
            (Task::Sync, Outcome::SyncFailed(failure)) => {
                self.note_report(Report::from_sync_failure(&failure));
                Screen::Menu(MenuItem::Sync)
            }
            (Task::Rename(name), Outcome::Saved) => {
                if let StatusRead::Read(status) = &mut self.status {
                    status.machine_name = name;
                }
                self.note(Note::Done("Saved.".to_owned()));
                Screen::Settings(SettingsItem::MachineName)
            }
            (Task::SetTheme { .. }, Outcome::Saved) => {
                self.note(Note::Done("Saved.".to_owned()));
                Screen::Settings(SettingsItem::Theme)
            }
            (Task::Rename(_), Outcome::Failed(e)) => {
                self.note_report(Report::from_error(&e));
                Screen::Settings(SettingsItem::MachineName)
            }
            (Task::SetTheme { previous }, Outcome::Failed(e)) => {
                self.appearance = previous;
                self.note_report(Report::from_error(&e));
                Screen::Settings(SettingsItem::Theme)
            }
            (task, outcome) => unreachable!("{task:?} cannot end with {outcome:?}"),
        }
    }

    /// Starts an update, chosen on [`Screen::Stopped`] when `from_stopped`.
    fn begin_update(&mut self, from_stopped: bool) -> (Screen, Option<Effect>) {
        self.note(Note::Heading("Update"));
        self.begin(Task::Update { from_stopped }, Job::Update)
    }

    /// The screen after an update, and the restart when kumo was replaced. A failure is followed by
    /// the command that installs kumo, unless there is nothing to install.
    fn on_update_done(&mut self, from_stopped: bool, outcome: Outcome) -> (Screen, Option<Effect>) {
        let screen = if from_stopped {
            Screen::Stopped { update: true }
        } else {
            Screen::Menu(MenuItem::Sync)
        };
        match outcome {
            Outcome::Updated(Updated::Installed { version, program }) => {
                let next = if self.quitting { "" } else { " Restarting…" };
                self.note(Note::Done(format!("Updated kumo to {version}.{next}")));
                (screen, Some(Effect::Restart(program)))
            }
            Outcome::Updated(Updated::UpToDate) => {
                self.newer = None;
                self.note(Note::Done(format!("kumo {VERSION} is the latest version.")));
                (screen, None)
            }
            Outcome::Failed(e) => {
                self.note_report(Report::from_error(&e));
                if !matches!(e, Error::ReleaseNotFound) {
                    self.note(Note::Hint("To install the latest kumo by hand, run:"));
                    self.note(Note::Detail(report::INSTALL_COMMAND.to_owned()));
                }
                (screen, None)
            }
            outcome => unreachable!("an update cannot end with {outcome:?}"),
        }
    }

    /// The screen after listing or applying the files or changing the encryption of one, and what
    /// to do next: a failed apply or change lists the files again, unless kumo is quitting.
    fn on_files_done(&mut self, task: Task, outcome: Outcome) -> (Screen, Option<Effect>) {
        match (task, outcome) {
            (Task::OpenFiles, Outcome::Files(rows)) => {
                (Screen::Files(Box::new(FileList::new(rows))), None)
            }
            (Task::OpenFiles, Outcome::Failed(e)) => {
                self.note(Note::Heading("Files"));
                self.note_report(Report::from_error(&e));
                (Screen::Menu(MenuItem::Files), None)
            }
            (Task::ReadFiles(reread), outcome) => {
                let Screen::Files(mut list) = self.take_screen() else {
                    unreachable!("the files are read again only under the Files list")
                };
                match outcome {
                    Outcome::Files(rows) => {
                        for (path, variables) in list.refresh(rows) {
                            let next = if variables.choosable() {
                                "Press e to choose values again.".to_owned()
                            } else {
                                report::no_values(&path, &variables)
                            };
                            self.note(Note::Info(format!(
                                "{path} changed, so it will be added with the whole file \
                                 encrypted. {next}"
                            )));
                        }
                        if let Reread::Typed(path) = &reread {
                            self.show_typed_path(&mut list, path);
                        }
                    }
                    Outcome::Failed(e) => {
                        if let Reread::Typed(path) = &reread {
                            list.forget_typed_path(path);
                        }
                        self.note_report(Report::from_error(&e));
                    }
                    outcome => unreachable!("reading the files cannot end with {outcome:?}"),
                }
                match reread {
                    Reread::AfterFailure { esc_pressed: true } => {
                        self.on_files_key(list, KeyEvent::from(KeyCode::Esc))
                    }
                    _ => (Screen::Files(list), None),
                }
            }
            (
                Task::ApplyFiles(list) | Task::Inspect { list, .. } | Task::Convert(list),
                Outcome::Cancelled,
            ) => {
                self.note(Note::Info(report::CANCELLED.to_owned()));
                (Screen::Files(list), None)
            }
            (Task::ApplyFiles(_), Outcome::FilesApplied(applied)) => {
                self.note_report(Report::applied(&applied));
                (Screen::Menu(MenuItem::Sync), None)
            }
            (Task::Inspect { list, .. }, Outcome::Inspected(_)) if self.quitting => {
                (Screen::Files(list), None)
            }
            (Task::Inspect { list, to }, Outcome::Inspected(inspection)) => {
                (self.inspected(list, to, inspection), None)
            }
            (Task::Convert(_), Outcome::Converted(converted)) => {
                self.note_report(Report::converted(&converted));
                (Screen::Menu(MenuItem::Sync), None)
            }
            (
                Task::ApplyFiles(list) | Task::Inspect { list, .. } | Task::Convert(list),
                Outcome::Failed(e),
            ) => {
                self.note_report(Report::from_error(&e));
                if self.quitting {
                    return (Screen::Files(list), None);
                }
                let job = Job::ListFiles(list.typed_paths().to_vec());
                let effect = self.run(
                    Task::ReadFiles(Reread::AfterFailure { esc_pressed: false }),
                    job,
                );
                (Screen::Files(list), Some(effect))
            }
            (task, outcome) => unreachable!("{task:?} cannot end with {outcome:?}"),
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Option<Effect> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.quit();
        }
        if is_modified_char(key) && !self.typing() {
            return None;
        }
        let (screen, effect) = match self.take_screen() {
            Screen::Busy(label) => (Screen::Busy(label), None),
            Screen::Ask(ask) => self.on_ask_key(ask, key),
            Screen::FirstRunTheme(cursor) => self.on_first_run_theme_key(cursor, key),
            Screen::FirstRun(form) => self.on_first_run_key(form, key),
            Screen::NameMachine(input) => self.on_name_key(input, key),
            Screen::Menu(item) => self.on_menu_key(item, key),
            Screen::Files(list) => self.on_files_key(list, key),
            Screen::ConfirmFiles(list) => self.on_confirm_files_key(list, key),
            Screen::ChooseValues(converting) => self.on_choose_values_key(converting, key),
            Screen::ConfirmConvert(converting, to) => {
                self.on_confirm_convert_key(converting, to, key)
            }
            Screen::Settings(item) => self.on_settings_key(item, key),
            Screen::Rename(input) => self.on_rename_key(input, key),
            Screen::SettingsTheme(cursor) => self.on_settings_theme_key(cursor, key),
            Screen::Stopped { update } => match key.code {
                KeyCode::Char('r') => self.begin(Task::Open, Job::Open),
                KeyCode::Char('u') if update => self.begin_update(true),
                KeyCode::Char('q') | KeyCode::Esc => {
                    (Screen::Stopped { update }, Some(Effect::Quit))
                }
                _ => (Screen::Stopped { update }, None),
            },
            Screen::UpdateOffer(version) => match key.code {
                KeyCode::Char('u') => self.begin_update(false),
                KeyCode::Char('l') | KeyCode::Esc => (Screen::Menu(MenuItem::Sync), None),
                KeyCode::Char('x') => {
                    self.note(Note::Info(format!(
                        "Skipped kumo {version}. Update in the menu still installs it."
                    )));
                    (
                        Screen::Menu(MenuItem::Sync),
                        Some(Effect::SkipVersion(version)),
                    )
                }
                _ => (Screen::UpdateOffer(version), None),
            },
        };
        self.screen = screen;
        effect
    }

    /// Whether the screen has an open text or passphrase field.
    fn typing(&self) -> bool {
        match &self.screen {
            Screen::FirstRun(_)
            | Screen::NameMachine(_)
            | Screen::Rename(_)
            | Screen::Ask(Ask::Passphrase { .. } | Ask::NewPassphrase { .. }) => true,
            Screen::Files(list) => list.path_field().is_some(),
            _ => false,
        }
    }

    /// Pastes `text` into the field being typed in: a field of the first-run form, the machine
    /// name, the new name in Settings, the path field of the Files list while no job runs, or a
    /// passphrase. Ignored on every other screen. A paste cut at the limit of the field is noted
    /// with the limit, never with the text.
    fn on_paste(&mut self, text: &str) {
        let idle = self.task.is_none();
        let (pasted, cut_note): (Pasted, fn() -> String) = match &mut self.screen {
            Screen::FirstRun(form) => (form.focused_mut().paste(text), text_paste_cut),
            Screen::NameMachine(input) | Screen::Rename(input) => {
                (input.paste(text), text_paste_cut)
            }
            Screen::Files(list) if idle => match list.paste_path(text) {
                Some(pasted) => (pasted, text_paste_cut),
                None => return,
            },
            Screen::Ask(Ask::Passphrase { input }) => (input.paste(text), secret_paste_cut),
            Screen::Ask(Ask::NewPassphrase {
                first,
                second,
                confirming,
            }) => {
                let typing = if *confirming { second } else { first };
                (typing.paste(text), secret_paste_cut)
            }
            _ => return,
        };
        if pasted == Pasted::Cut {
            match self.screen {
                Screen::Files(_) => self.note_files_heading(),
                Screen::Rename(_) => self.note_settings_heading(),
                _ => {}
            }
            self.note(Note::Warning(cut_note()));
        }
    }

    fn on_menu_key(&mut self, item: MenuItem, key: KeyEvent) -> (Screen, Option<Effect>) {
        let chosen = match key.code {
            KeyCode::Left | KeyCode::Up | KeyCode::Char('h' | 'k') => {
                return (Screen::Menu(item.prev()), None);
            }
            KeyCode::Right | KeyCode::Down | KeyCode::Tab | KeyCode::Char('l' | 'j') => {
                return (Screen::Menu(item.next()), None);
            }
            KeyCode::Enter => item,
            KeyCode::Char('s') => MenuItem::Sync,
            KeyCode::Char('f') => MenuItem::Files,
            KeyCode::Char('o') => MenuItem::Settings,
            KeyCode::Char('u') => MenuItem::Update,
            KeyCode::Char('q') => MenuItem::Quit,
            _ => return (Screen::Menu(item), None),
        };
        match chosen {
            MenuItem::Sync => {
                self.note(Note::Heading("Sync"));
                self.begin(Task::Sync, Job::Sync)
            }
            MenuItem::Files => {
                self.files_heading_noted = false;
                self.begin(Task::OpenFiles, Job::ListFiles(Vec::new()))
            }
            MenuItem::Settings => {
                self.settings_heading_noted = false;
                (Screen::Settings(SettingsItem::MachineName), None)
            }
            MenuItem::Update => self.begin_update(false),
            MenuItem::Quit => (Screen::Menu(chosen), Some(Effect::Quit)),
        }
    }

    /// Moves, marks and applies on the list, or edits the path field or uses the panel while one
    /// is open. A typed path already in the list gets the cursor; another one is looked up first.
    /// Keys are ignored while the files are listed again, except Esc while the files are listed
    /// again after a failed apply, read or change ([`Reread::AfterFailure`]), which is applied once
    /// the listing ends.
    fn on_files_key(&mut self, mut list: Box<FileList>, key: KeyEvent) -> (Screen, Option<Effect>) {
        if let Some(Task::ReadFiles(Reread::AfterFailure { esc_pressed })) = &mut self.task
            && key.code == KeyCode::Esc
        {
            *esc_pressed = true;
        }
        if self.task.is_some() {
            return (Screen::Files(list), None);
        }
        if list.panel().is_some() {
            if on_panel_list_key(&mut list, key.code) {
                return (Screen::Files(list), None);
            }
            match key.code {
                KeyCode::Enter => {
                    if let Some((id, to)) = list.panel_choose() {
                        return self.inspect(list, id, to);
                    }
                }
                KeyCode::Esc => list.panel_back(),
                _ => {}
            }
            return (Screen::Files(list), None);
        }
        if let Some(mut field) = list.take_path_field() {
            if key.code == KeyCode::Esc {
                return (Screen::Files(list), None);
            }
            if field.handle(key) != Edit::Submit {
                list.restore_path_field(field);
                return (Screen::Files(list), None);
            }
            self.note_files_heading();
            match field.text().parse::<HomePath>() {
                Ok(path) => {
                    self.note(Note::entered("Path", path.to_string()));
                    if list.position(&path).is_some() {
                        self.show_typed_path(&mut list, &path);
                    } else {
                        list.add_typed_path(path.clone());
                        let job = Job::ListFiles(list.typed_paths().to_vec());
                        let effect = self.run(Task::ReadFiles(Reread::Typed(path)), job);
                        return (Screen::Files(list), Some(effect));
                    }
                }
                Err(e) => {
                    self.note_report(Report::from_error(&e));
                    list.restore_path_field(field);
                }
            }
            return (Screen::Files(list), None);
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => list.move_up(),
            KeyCode::Down | KeyCode::Char('j') => list.move_down(),
            KeyCode::Home | KeyCode::Char('g') => list.move_to_first(),
            KeyCode::End | KeyCode::Char('G') => list.move_to_last(),
            KeyCode::Char(' ') | KeyCode::Enter if list.on_add_path() => list.open_path_field(),
            KeyCode::Char(' ') => list.toggle_mark(),
            KeyCode::Char('e') if list.on_convertible() && list.any_marked() => {
                self.note_files_heading();
                self.note(Note::Info(
                    "Apply or clear the marked files before changing the encryption of a tracked \
                     file."
                        .to_owned(),
                ));
            }
            KeyCode::Char('e') => list.open_encryption_menu(),
            KeyCode::Enter if list.any_marked() => {
                self.note_files_heading();
                self.note_all(report::changes_notes(list.items()));
                return (Screen::ConfirmFiles(list), None);
            }
            KeyCode::Esc => return (Screen::Menu(MenuItem::Files), None),
            _ => {}
        }
        (Screen::Files(list), None)
    }

    fn on_confirm_files_key(
        &mut self,
        list: Box<FileList>,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.note(Note::entered(APPLY_QUESTION, "yes"));
                let job = Job::ApplyFiles(list.changes());
                self.begin(Task::ApplyFiles(list), job)
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.note(Note::entered(APPLY_QUESTION, "no"));
                (Screen::Files(list), None)
            }
            _ => (Screen::ConfirmFiles(list), None),
        }
    }

    /// Notes the "Files" heading unless it is noted since Files was last chosen in the menu.
    fn note_files_heading(&mut self) {
        if !self.files_heading_noted {
            self.note(Note::Heading("Files"));
            self.files_heading_noted = true;
        }
    }

    /// Points the cursor at the item at `path` and marks it when it can be added, noting what was
    /// found. A path that cannot be added is no longer looked up.
    fn show_typed_path(&mut self, list: &mut FileList, path: &HomePath) {
        let Some(at) = list.position(path) else {
            return;
        };
        list.point_at(at);
        let item = &list.items()[at];
        let note = report::typed_path_note(&item.row.path, &item.row.state);
        match item.row.state {
            FileState::Addable(_) => list.mark_at(at),
            FileState::Tracked { .. } => {}
            FileState::Missing | FileState::SameFileAs(_) | FileState::Refused(_) => {
                list.forget_typed_path(path);
            }
        }
        self.note(note);
    }

    /// Moves the cursor and uses the theme under it at once; Enter goes on to the first-run form.
    fn on_first_run_theme_key(
        &mut self,
        cursor: Appearance,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        if let Some(moved) = moved_in(&THEMES, cursor, key.code) {
            self.appearance = moved;
            return (Screen::FirstRunTheme(moved), None);
        }
        match key.code {
            KeyCode::Enter => {
                self.note(Note::entered("Theme", theme_label(cursor)));
                self.note(Note::Info(
                    "kumo clones the remote into ~/.kumo. Use a private repository that is empty \
                     or already set up by kumo.\n\
                     For example https://github.com/<you>/.kumo.git, or an SSH URL."
                        .to_owned(),
                ));
                let form = FirstRunForm {
                    url: TextInput::default(),
                    machine_name: TextInput::new(&self.machine_suggestion),
                    focus: FirstRunField::Url,
                };
                (Screen::FirstRun(form), None)
            }
            KeyCode::Esc => (Screen::FirstRunTheme(cursor), Some(Effect::Quit)),
            _ => (Screen::FirstRunTheme(cursor), None),
        }
    }

    /// Edits the field with the focus; Esc clears that field, or quits when it is empty.
    fn on_first_run_key(
        &mut self,
        mut form: FirstRunForm,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        let other = match form.focus {
            FirstRunField::Url => FirstRunField::MachineName,
            FirstRunField::MachineName => FirstRunField::Url,
        };
        match key.code {
            KeyCode::Esc if form.focused().is_empty() => {
                return (Screen::FirstRun(form), Some(Effect::Quit));
            }
            KeyCode::Esc => {
                *form.focused_mut() = TextInput::default();
                return (Screen::FirstRun(form), None);
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                form.focus = other;
                return (Screen::FirstRun(form), None);
            }
            _ => {}
        }
        match form.focused_mut().handle(key) {
            Edit::Submit if form.url.text().trim().is_empty() => {
                self.note(Note::Failed("Enter the remote URL.".to_owned()));
                form.focus = FirstRunField::Url;
            }
            Edit::Submit if form.focus == FirstRunField::Url => {
                form.focus = FirstRunField::MachineName;
            }
            Edit::Submit => match form.machine_name.text().parse::<MachineName>() {
                Ok(machine_name) => {
                    let url = form.url.text().trim().to_owned();
                    self.note(Note::entered(
                        "Remote URL",
                        printable(&redact_remote_url(&url)),
                    ));
                    self.note(Note::entered("Machine name", machine_name.to_string()));
                    let job = Job::FirstRun {
                        url,
                        machine_name,
                        theme: self.appearance,
                    };
                    return self.begin(Task::FirstRun(form), job);
                }
                Err(e) => self.note_report(Report::from_error(&e)),
            },
            Edit::Changed | Edit::Ignored => {}
        }
        (Screen::FirstRun(form), None)
    }

    /// Edits the machine name; Esc clears it, or quits when it is empty.
    fn on_name_key(&mut self, mut input: TextInput, key: KeyEvent) -> (Screen, Option<Effect>) {
        match key.code {
            KeyCode::Esc if input.is_empty() => {
                return (Screen::NameMachine(input), Some(Effect::Quit));
            }
            KeyCode::Esc => return (Screen::NameMachine(TextInput::default()), None),
            _ => {}
        }
        if input.handle(key) == Edit::Submit {
            match input.text().parse::<MachineName>() {
                Ok(machine_name) => {
                    self.note(Note::entered("Machine name", machine_name.to_string()));
                    return self.begin(Task::NameMachine, Job::NameMachine(machine_name));
                }
                Err(e) => self.note_report(Report::from_error(&e)),
            }
        }
        (Screen::NameMachine(input), None)
    }

    fn on_ask_key(&mut self, ask: Ask, key: KeyEvent) -> (Screen, Option<Effect>) {
        let yes_or_no = ask.yes_or_no();
        let declined = yes_or_no.is_some() && key.code == KeyCode::Char('n');
        if key.code == KeyCode::Esc || declined {
            if let Some(question) = yes_or_no {
                self.note(Note::entered(question, "no"));
            }
            let answer = ask.cancel();
            return (Screen::Busy("Cancelling…"), Some(Effect::Answer(answer)));
        }
        match ask {
            Ask::Passphrase { mut input } => match input.handle(key) {
                Edit::Submit if !input.is_empty() => {
                    self.note(Note::entered("Passphrase", masked(&input)));
                    (
                        Screen::Busy("Checking the passphrase…"),
                        Some(Effect::Answer(Answer::Passphrase(Some(input.take())))),
                    )
                }
                _ => (Screen::Ask(Ask::Passphrase { input }), None),
            },
            Ask::NewPassphrase {
                mut first,
                mut second,
                confirming,
            } => {
                let typing = if confirming { &mut second } else { &mut first };
                let submitted = typing.handle(key) == Edit::Submit && !typing.is_empty();
                let ask = |first, second, confirming| {
                    Screen::Ask(Ask::NewPassphrase {
                        first,
                        second,
                        confirming,
                    })
                };
                match (submitted, confirming) {
                    (false, _) => (ask(first, second, confirming), None),
                    (true, false) if first.chars() < MIN_PASSPHRASE_CHARS => {
                        self.note(Note::Failed(format!(
                            "The passphrase needs at least {MIN_PASSPHRASE_CHARS} characters. \
                             Type it again."
                        )));
                        first.clear();
                        (ask(first, second, false), None)
                    }
                    (true, false) => (ask(first, second, true), None),
                    (true, true) if first.matches(&second) => {
                        self.note(Note::entered("New passphrase", masked(&first)));
                        (
                            Screen::Busy("Creating the data key…"),
                            Some(Effect::Answer(Answer::NewPassphrase(Some(first.take())))),
                        )
                    }
                    (true, true) => {
                        self.note(Note::Failed(
                            "The two passphrases differ. Type them again.".to_owned(),
                        ));
                        first.clear();
                        second.clear();
                        (ask(first, second, false), None)
                    }
                }
            }
            Ask::Confirm | Ask::RemoveFiles => self.on_agree_key(ask, key),
            Ask::Choose {
                path,
                kind,
                first_sync,
            } => {
                let choice = match key.code {
                    KeyCode::Char('m') => Choice::Mine,
                    KeyCode::Char('r') => Choice::Theirs,
                    _ => {
                        let ask = Ask::Choose {
                            path,
                            kind,
                            first_sync,
                        };
                        return (Screen::Ask(ask), None);
                    }
                };
                self.note(Note::entered("Keep", choice_label(kind, choice)));
                (
                    Screen::Busy(SYNCING),
                    Some(Effect::Answer(Answer::Choose(Some(choice)))),
                )
            }
        }
    }

    /// Sends yes to a question with [`Ask::yes_or_no`] on a key that agrees.
    fn on_agree_key(&mut self, ask: Ask, key: KeyEvent) -> (Screen, Option<Effect>) {
        let (question, label, answer) = match (&ask, key.code) {
            (Ask::Confirm, KeyCode::Char('y') | KeyCode::Enter) => {
                (SYNC_QUESTION, SYNCING, Answer::Confirm(true))
            }
            (Ask::RemoveFiles, KeyCode::Char('y')) => (
                REMOVE_QUESTION,
                "Setting up the remote…",
                Answer::RemoveFiles(true),
            ),
            _ => return (Screen::Ask(ask), None),
        };
        self.note(Note::entered(question, "yes"));
        (Screen::Busy(label), Some(Effect::Answer(answer)))
    }
}

/// Moves the cursor of the panel of `list` for Up/k and Down/j, and checks or unchecks a variable
/// of its value picker for Space. `false` for any other key.
fn on_panel_list_key(list: &mut FileList, code: KeyCode) -> bool {
    match code {
        KeyCode::Up | KeyCode::Char('k') => list.panel_up(),
        KeyCode::Down | KeyCode::Char('j') => list.panel_down(),
        KeyCode::Char(' ') => list.panel_mark(),
        _ => return false,
    }
    true
}

/// The item of `items` before `cursor` for Up or `k`, the one after it for Down or `j`, staying at
/// either end; `None` for any other key. `items` is not empty.
fn moved_in<T: Copy + PartialEq>(items: &[T], cursor: T, code: KeyCode) -> Option<T> {
    let at = items.iter().position(|&item| item == cursor).unwrap_or(0);
    let to = match code {
        KeyCode::Up | KeyCode::Char('k') => at.saturating_sub(1),
        KeyCode::Down | KeyCode::Char('j') => (at + 1).min(items.len() - 1),
        _ => return None,
    };
    Some(items[to])
}

/// `hostname` without a trailing `.local`, or an empty string when that is not a valid machine
/// name.
pub(crate) fn suggested_machine_name(hostname: &str) -> String {
    let name = hostname.strip_suffix(".local").unwrap_or(hostname);
    name.parse::<MachineName>()
        .map(String::from)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;

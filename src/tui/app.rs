//! The state of the interface and how each event changes it. Nothing here touches the terminal,
//! the engine or the clock: [`App::update`] only returns the [`Effect`] the event loop carries out,
//! and keeps the [`Note`]s it prints above the live area.

mod diff;
mod files;
mod report;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(crate) use diff::{DiffKind, DiffLine};
pub(crate) use files::{FileList, Item, LIST_ROWS, Line, window};
pub(crate) use report::Report;

use crate::Error;
use crate::config::MachineName;
use crate::fs::home::HomePath;
use crate::git::parse::redact_urls;
use crate::ops::files::{FileState, Refusal};
use crate::sync::{Choice, RepoStatus, SyncOutcome, SyncPlan};
use crate::tui::Event;
use crate::tui::input::{Edit, SecretInput, TextInput};
use crate::tui::worker::{Answer, Done, FromWorker, Job, Outcome, Question};

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The question asked before applying the marked files.
pub(crate) const APPLY_QUESTION: &str = "Apply these changes?";

/// What the event loop does after an event.
#[derive(Debug)]
pub(crate) enum Effect {
    Run(Job),
    Answer(Answer),
    Quit,
    /// Quits without waiting for the worker's step to end.
    ForceQuit,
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
    /// Something the user should know before agreeing, such as secrets in a file not encrypted.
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
    /// Lists the files; `focus` is a path typed in, to point the cursor at.
    ListFiles {
        focus: Option<HomePath>,
    },
    /// Applies the marked files of the list, which comes back when the user cancels or the apply
    /// fails.
    ApplyFiles(Box<FileList>),
}

impl Task {
    fn label(&self) -> &'static str {
        match self {
            Self::Open => "Opening the data repository…",
            Self::FirstRun(_) => "Cloning the remote…",
            Self::NameMachine => "Saving the machine name…",
            Self::Sync => "Syncing…",
            Self::ListFiles { .. } => "Reading your files…",
            Self::ApplyFiles(_) => "Applying the changes…",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuItem {
    Sync,
    Files,
    Quit,
}

impl MenuItem {
    pub(crate) const ALL: [Self; 3] = [Self::Sync, Self::Files, Self::Quit];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Sync => "Sync",
            Self::Files => "Files",
            Self::Quit => "Quit",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Sync => "Send and receive files with your other Macs",
            Self::Files => "Choose the files kumo syncs",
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
    /// Which version of the conflicting entry at `path` to keep.
    Resolve {
        path: HomePath,
    },
}

impl Ask {
    fn cancel(&self) -> Answer {
        match self {
            Self::Passphrase { .. } => Answer::Passphrase(None),
            Self::NewPassphrase { .. } => Answer::NewPassphrase(None),
            Self::Confirm => Answer::Confirm(false),
            Self::Resolve { .. } => Answer::Resolve(None),
        }
    }
}

fn cancel(question: &Question) -> Answer {
    match question {
        Question::Passphrase { .. } => Answer::Passphrase(None),
        Question::NewPassphrase => Answer::NewPassphrase(None),
        Question::Confirm(_) => Answer::Confirm(false),
        Question::Resolve(_) => Answer::Resolve(None),
    }
}

/// What the live area at the bottom shows.
#[derive(Debug)]
pub(crate) enum Screen {
    /// The worker is running a step; the label says which.
    Busy(&'static str),
    Ask(Ask),
    FirstRun(FirstRunForm),
    NameMachine(TextInput),
    Menu(MenuItem),
    /// The files to mark. Keys other than Ctrl-C are ignored while the files are read again.
    Files(Box<FileList>),
    /// Asks whether to apply the marked files.
    ConfirmFiles(Box<FileList>),
    /// Opening the data repository or saving the machine name failed. `r` opens it again; `q` or
    /// Esc quits.
    Stopped,
}

#[derive(Debug)]
pub(crate) struct App {
    screen: Screen,
    task: Option<Task>,
    status: Option<RepoStatus>,
    /// Ctrl-C was pressed while the worker was busy.
    quitting: bool,
    machine_suggestion: String,
    notes: Vec<Note>,
}

impl App {
    /// `machine_suggestion` fills the machine name field of the first-run and name screens.
    pub(crate) fn new(machine_suggestion: String) -> Self {
        Self {
            screen: Screen::Busy(""),
            task: None,
            status: None,
            quitting: false,
            machine_suggestion,
            notes: vec![Note::Banner],
        }
    }

    pub(crate) fn screen(&self) -> &Screen {
        &self.screen
    }

    pub(crate) fn status(&self) -> Option<&RepoStatus> {
        self.status.as_ref()
    }

    /// The label of the worker's job while one runs.
    pub(crate) fn working(&self) -> Option<&'static str> {
        self.task.as_ref().map(Task::label)
    }

    /// The notes added since the last call, oldest first.
    pub(crate) fn take_notes(&mut self) -> Vec<Note> {
        std::mem::take(&mut self.notes)
    }

    pub(crate) fn start(&mut self) -> Effect {
        self.screen = Screen::Busy(Task::Open.label());
        self.task = Some(Task::Open);
        Effect::Run(Job::Open)
    }

    pub(crate) fn update(&mut self, event: Event) -> Option<Effect> {
        match event {
            Event::Key(key) => self.on_key(key),
            Event::Worker(FromWorker::Ask(question)) => self.on_question(question),
            Event::Worker(FromWorker::Done(done)) => self.on_done(done),
            Event::Resize => None,
        }
    }

    fn note(&mut self, note: Note) {
        self.notes.push(note);
    }

    /// The report's message, then its details and hint.
    fn note_report(&mut self, report: Report) {
        self.note(if report.failed {
            Note::Failed(report.message)
        } else {
            Note::Done(report.message)
        });
        self.notes
            .extend(report.details.into_iter().map(Note::Detail));
        if let Some(hint) = report.hint {
            self.note(Note::Hint(hint));
        }
    }

    fn begin(&mut self, task: Task, job: Job) -> (Screen, Option<Effect>) {
        let label = task.label();
        self.task = Some(task);
        (Screen::Busy(label), Some(Effect::Run(job)))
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

    fn on_question(&mut self, question: Question) -> Option<Effect> {
        if self.quitting {
            return Some(Effect::Answer(cancel(&question)));
        }
        let ask = match question {
            Question::Passphrase { retry } => {
                if retry {
                    self.note(Note::Failed("Wrong passphrase. Try again.".to_owned()));
                }
                Ask::Passphrase {
                    input: SecretInput::default(),
                }
            }
            Question::NewPassphrase => {
                self.note(Note::Info(
                    "The first file needs a new passphrase. Every Mac asks for it, and it cannot \
                     be recovered."
                        .to_owned(),
                ));
                Ask::NewPassphrase {
                    first: SecretInput::default(),
                    second: SecretInput::default(),
                    confirming: false,
                }
            }
            Question::Confirm(plan) => {
                self.note_plan(&plan);
                Ask::Confirm
            }
            Question::Resolve(conflict) => {
                let path = conflict.path().clone();
                self.note(Note::Info(match (&conflict.mine, &conflict.theirs) {
                    (None, _) => {
                        format!("{path} changed on the remote but is no longer synced on this Mac.")
                    }
                    (_, None) => {
                        format!("{path} changed on this Mac but is no longer synced on the remote.")
                    }
                    _ => {
                        format!("{path} changed on this Mac and on the remote since the last sync.")
                    }
                }));
                self.note(Note::Diff(diff::lines(
                    conflict.mine.as_ref().map(|v| v.bytes.as_slice()),
                    conflict.theirs.as_ref().map(|v| v.bytes.as_slice()),
                )));
                Ask::Resolve { path }
            }
        };
        self.screen = Screen::Ask(ask);
        None
    }

    /// The counts and paths of `plan` when it moves or resolves any file, the resolved entries
    /// last, then its commits when the two sides differ, or that the remote has none.
    fn note_plan(&mut self, plan: &SyncPlan) {
        let [send, receive, forget] = report::unresolved(plan);
        let forgotten = plan.resolved.iter().filter(|r| r.removed).count();
        let kept = plan.resolved.len() - forgotten;
        let any_forget = !forget.is_empty() || forgotten > 0;
        let moves = !(send.is_empty() && receive.is_empty() && forget.is_empty());
        if moves || !plan.resolved.is_empty() {
            let mut counts = vec![
                format!("{} send", send.len()),
                format!("{} receive", receive.len()),
                format!("{} forget", forget.len() + forgotten),
            ];
            if kept > 0 {
                counts.push(format!("{kept} keep"));
            }
            self.note(Note::Info(counts.join(" · ")));
            for (kind, paths) in [("send", send), ("receive", receive), ("forget", forget)] {
                for path in paths {
                    self.note(Note::Detail(format!("{kind:<8}{path}")));
                }
            }
            for resolved in &plan.resolved {
                self.note(Note::Detail(report::planned(resolved)));
            }
        }
        match plan.divergence {
            Some(divergence) if divergence.ahead == 0 && divergence.behind == 0 => {}
            Some(divergence) => self.note(Note::Info(format!(
                "{} to push · {} to pull",
                count(divergence.ahead, "commit"),
                count(divergence.behind, "commit")
            ))),
            None => self.note(Note::Info("The remote has no commits yet.".to_owned())),
        }
        if any_forget {
            self.note(Note::Hint(
                "Forgotten entries are no longer synced; their files stay.",
            ));
        }
    }

    fn on_done(&mut self, done: Done) -> Option<Effect> {
        if done.status.is_some() {
            self.status = done.status;
        }
        let task = self.task.take()?;
        let mut next = None;
        self.screen = match (task, done.outcome) {
            (Task::Open | Task::NameMachine, Outcome::NoDataRepo) => {
                self.note(Note::Heading("Set up kumo on this Mac"));
                self.note(Note::Info(
                    "kumo clones the remote into ~/.kumo. An empty remote is set up for kumo."
                        .to_owned(),
                ));
                Screen::FirstRun(FirstRunForm {
                    url: TextInput::default(),
                    machine_name: TextInput::new(&self.machine_suggestion),
                    focus: FirstRunField::Url,
                })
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
                Screen::Menu(MenuItem::Sync)
            }
            (Task::Open, Outcome::Failed(Error::MachineNotSet)) => {
                self.note(Note::Heading("This Mac has no name yet"));
                Screen::NameMachine(TextInput::new(&self.machine_suggestion))
            }
            (task @ (Task::Open | Task::NameMachine), Outcome::Failed(e)) => {
                if matches!(task, Task::Open) {
                    self.note(Note::Heading("Open ~/.kumo"));
                }
                self.note_report(Report::from_error(&e));
                Screen::Stopped
            }
            (Task::FirstRun(form), Outcome::Failed(e)) => {
                self.note_report(Report::from_error(&e));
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
            (task @ (Task::ListFiles { .. } | Task::ApplyFiles(_)), outcome) => {
                let (screen, job) = self.on_files_done(task, outcome);
                next = job;
                screen
            }
            (task, outcome) => unreachable!("{task:?} cannot end with {outcome:?}"),
        };
        if self.quitting {
            Some(Effect::Quit)
        } else {
            next.map(Effect::Run)
        }
    }

    /// The screen after listing or applying the files, and the job to run next: a failed apply
    /// lists the files again, unless kumo is quitting.
    fn on_files_done(&mut self, task: Task, outcome: Outcome) -> (Screen, Option<Job>) {
        match (task, outcome) {
            (Task::ListFiles { focus }, Outcome::Files(rows)) => {
                let mut list = match std::mem::replace(&mut self.screen, Screen::Busy("")) {
                    Screen::Files(mut list) => {
                        list.refresh(rows);
                        list
                    }
                    _ => Box::new(FileList::new(rows)),
                };
                if let Some(path) = focus {
                    self.focus(&mut list, &path);
                }
                (Screen::Files(list), None)
            }
            (Task::ListFiles { focus }, Outcome::Failed(e)) => {
                let screen = if let Screen::Files(mut list) =
                    std::mem::replace(&mut self.screen, Screen::Busy(""))
                {
                    if let Some(path) = &focus {
                        list.extra.retain(|extra| extra != path);
                    }
                    Screen::Files(list)
                } else {
                    self.note(Note::Heading("Files"));
                    Screen::Menu(MenuItem::Files)
                };
                self.note_report(Report::from_error(&e));
                (screen, None)
            }
            (Task::ApplyFiles(list), Outcome::Cancelled) => {
                self.note(Note::Info(report::CANCELLED.to_owned()));
                (Screen::Files(list), None)
            }
            (Task::ApplyFiles(_), Outcome::FilesApplied(applied)) => {
                self.note_report(Report::applied(&applied));
                (Screen::Menu(MenuItem::Sync), None)
            }
            (Task::ApplyFiles(list), Outcome::Failed(e)) => {
                self.note_report(Report::from_error(&e));
                if self.quitting {
                    return (Screen::Files(list), None);
                }
                let job = Job::ListFiles(list.extra.clone());
                self.task = Some(Task::ListFiles { focus: None });
                (Screen::Files(list), Some(job))
            }
            (task, outcome) => unreachable!("{task:?} cannot end with {outcome:?}"),
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Option<Effect> {
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.quit();
        }
        let screen = std::mem::replace(&mut self.screen, Screen::Busy(""));
        let (screen, effect) = match screen {
            Screen::Busy(label) => (Screen::Busy(label), None),
            Screen::Ask(ask) => self.on_ask_key(ask, key),
            Screen::FirstRun(form) => self.on_first_run_key(form, key),
            Screen::NameMachine(input) => self.on_name_key(input, key),
            Screen::Menu(item) => self.on_menu_key(item, key),
            Screen::Files(list) => self.on_files_key(list, key),
            Screen::ConfirmFiles(list) => self.on_confirm_files_key(list, key),
            Screen::Stopped => match key.code {
                KeyCode::Char('r') => self.begin(Task::Open, Job::Open),
                KeyCode::Char('q') | KeyCode::Esc => (Screen::Stopped, Some(Effect::Quit)),
                _ => (Screen::Stopped, None),
            },
        };
        self.screen = screen;
        effect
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
            KeyCode::Char('q') => MenuItem::Quit,
            _ => return (Screen::Menu(item), None),
        };
        match chosen {
            MenuItem::Sync => {
                self.note(Note::Heading("Sync"));
                self.begin(Task::Sync, Job::Sync)
            }
            MenuItem::Files => {
                self.begin(Task::ListFiles { focus: None }, Job::ListFiles(Vec::new()))
            }
            MenuItem::Quit => (Screen::Menu(chosen), Some(Effect::Quit)),
        }
    }

    /// Moves, marks and applies on the list, or edits the custom path field while it is open. A
    /// typed path already in the list gets the cursor; another one is looked up first. Keys are
    /// ignored while a typed path is being looked up.
    fn on_files_key(&mut self, mut list: Box<FileList>, key: KeyEvent) -> (Screen, Option<Effect>) {
        if self.task.is_some() {
            return (Screen::Files(list), None);
        }
        if let Some(mut field) = list.field.take() {
            if key.code == KeyCode::Esc {
                return (Screen::Files(list), None);
            }
            if field.handle(key) != Edit::Submit {
                list.field = Some(field);
                return (Screen::Files(list), None);
            }
            self.start_files(&mut list);
            match field.text().parse::<HomePath>() {
                Ok(path) => {
                    self.note(Note::entered("Path", path.to_string()));
                    if list.position(&path).is_some() {
                        self.focus(&mut list, &path);
                    } else {
                        list.extra.push(path.clone());
                        let job = Job::ListFiles(list.extra.clone());
                        self.task = Some(Task::ListFiles { focus: Some(path) });
                        return (Screen::Files(list), Some(Effect::Run(job)));
                    }
                }
                Err(e) => {
                    self.note_report(Report::from_error(&e));
                    list.field = Some(field);
                }
            }
            return (Screen::Files(list), None);
        }
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => list.move_by(false),
            KeyCode::Down | KeyCode::Char('j') => list.move_by(true),
            KeyCode::Home | KeyCode::Char('g') => list.move_to_end(false),
            KeyCode::End | KeyCode::Char('G') => list.move_to_end(true),
            KeyCode::Char(' ') | KeyCode::Enter if list.on_custom() => {
                list.field = Some(TextInput::new("~/"));
            }
            KeyCode::Char(' ') => list.toggle_mark(),
            KeyCode::Char('e') => list.toggle_plain(),
            KeyCode::Enter if list.any_marked() => {
                self.note_changes(&mut list);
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

    /// Notes the "Files" heading the first time `list` notes anything.
    fn start_files(&mut self, list: &mut FileList) {
        if !list.started {
            self.note(Note::Heading("Files"));
            list.started = true;
        }
    }

    /// Points the cursor at the item at `path` and marks it when it can be added, noting what was
    /// found. A path that cannot be added is no longer looked up.
    fn focus(&mut self, list: &mut FileList, path: &HomePath) {
        let Some(at) = list.position(path) else {
            return;
        };
        list.point_at(at);
        let item = &mut list.items[at];
        let shown = item.row.path.clone();
        let refused = match &item.row.state {
            FileState::Addable { .. } => {
                item.marked = true;
                self.note(Note::Info(format!("Marked {shown} to add.")));
                return;
            }
            FileState::Tracked { .. } => {
                self.note(Note::Info(format!("{shown} is already tracked.")));
                return;
            }
            FileState::Missing => format!("{shown} does not exist."),
            FileState::SameFileAs(other) => {
                format!("{shown} is the same file as {other}, which is already tracked.")
            }
            FileState::Unreadable(Refusal::NotAFile) => format!("{shown} is not a regular file."),
            FileState::Unreadable(Refusal::TooLarge { limit }) => {
                format!("{shown} is larger than {} MiB.", limit / (1024 * 1024))
            }
            FileState::Unreadable(Refusal::InDataRepository) => {
                format!("{shown} points into ~/.kumo.")
            }
            FileState::Unreadable(Refusal::Other(message)) => {
                format!("{shown} cannot be read: {message}.")
            }
        };
        self.note(Note::Failed(refused));
        list.extra.retain(|extra| extra != path);
    }

    /// The counts of the marked files, a line for each, a warning for each file added without
    /// encryption that looks like it holds secrets, and hints.
    fn note_changes(&mut self, list: &mut FileList) {
        self.start_files(list);
        let adding = list.items.iter().filter(|item| item.adding()).count();
        let untracking = list.items.iter().filter(|item| item.untracking()).count();
        let counts: Vec<String> = [(adding, "add"), (untracking, "stop tracking")]
            .into_iter()
            .filter(|(n, _)| *n > 0)
            .map(|(n, kind)| format!("{n} {kind}"))
            .collect();
        self.note(Note::Info(counts.join(" · ")));
        for item in &list.items {
            let path = &item.row.path;
            if item.untracking() {
                self.note(Note::Detail(format!("{:<14}{path}", "stop tracking")));
            } else if item.adding() {
                let plain = if item.plain { ", not encrypted" } else { "" };
                self.note(Note::Detail(format!("{:<14}{path}{plain}", "add")));
            }
        }
        let mut warned = false;
        for item in list.items.iter().filter(|item| item.adding() && item.plain) {
            if let FileState::Addable { warning } = &item.row.state {
                for text in report::secrets(&item.row.path, warning) {
                    self.note(Note::Warning(text));
                    warned = true;
                }
            }
        }
        if untracking > 0 {
            self.note(Note::Hint(
                "Files you stop tracking stay in your home directory.",
            ));
        }
        if warned {
            self.note(Note::Hint("To encrypt a file, answer n and press e on it."));
        }
    }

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
            KeyCode::Esc => return (Screen::FirstRun(form), Some(Effect::Quit)),
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                form.focus = other;
                return (Screen::FirstRun(form), None);
            }
            _ => {}
        }
        let input = match form.focus {
            FirstRunField::Url => &mut form.url,
            FirstRunField::MachineName => &mut form.machine_name,
        };
        match input.handle(key) {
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
                    self.note(Note::entered("Remote URL", redact_urls(&url)));
                    self.note(Note::entered("Machine name", machine_name.to_string()));
                    return self.begin(Task::FirstRun(form), Job::FirstRun { url, machine_name });
                }
                Err(e) => self.note_report(Report::from_error(&e)),
            },
            Edit::Changed | Edit::Ignored => {}
        }
        (Screen::FirstRun(form), None)
    }

    fn on_name_key(&mut self, mut input: TextInput, key: KeyEvent) -> (Screen, Option<Effect>) {
        if key.code == KeyCode::Esc {
            return (Screen::NameMachine(input), Some(Effect::Quit));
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
        let declined = matches!(ask, Ask::Confirm) && key.code == KeyCode::Char('n');
        if key.code == KeyCode::Esc || declined {
            if matches!(ask, Ask::Confirm) {
                self.note(Note::entered("Sync these changes?", "no"));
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
            Ask::Confirm => match key.code {
                KeyCode::Char('y') | KeyCode::Enter => {
                    self.note(Note::entered("Sync these changes?", "yes"));
                    (
                        Screen::Busy("Syncing…"),
                        Some(Effect::Answer(Answer::Confirm(true))),
                    )
                }
                _ => (Screen::Ask(Ask::Confirm), None),
            },
            Ask::Resolve { path } => {
                let choice = match key.code {
                    KeyCode::Char('m') => Choice::Mine,
                    KeyCode::Char('r') => Choice::Theirs,
                    _ => return (Screen::Ask(Ask::Resolve { path }), None),
                };
                self.note(Note::entered("Keep", side(choice)));
                (
                    Screen::Busy("Syncing…"),
                    Some(Effect::Answer(Answer::Resolve(Some(choice)))),
                )
            }
        }
    }
}

/// The side `choice` keeps: `this Mac` or `the remote`.
pub(crate) fn side(choice: Choice) -> &'static str {
    match choice {
        Choice::Mine => "this Mac",
        Choice::Theirs => "the remote",
    }
}

/// `1 file`, `2 files`.
pub(crate) fn count(n: impl Into<u64>, noun: &str) -> String {
    match n.into() {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

pub(crate) fn masked(input: &SecretInput) -> String {
    "•".repeat(input.chars())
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

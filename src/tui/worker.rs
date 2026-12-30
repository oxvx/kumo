//! The thread that runs the engine. It owns the [`Ctx`] and the [`Session`], takes one [`Job`] at a
//! time and asks its questions through the drawing thread.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Error;
use crate::config::{Appearance, MachineName};
use crate::crypto::SecretString;
use crate::crypto::kdf::KdfParams;
use crate::data::entry::{Encryption, EntryId};
use crate::env::Env;
use crate::fs::home::HomePath;
use crate::fs::root;
use crate::ops::convert::{self, Converted, Inspection};
use crate::ops::files::{Applied, Changes, FileRow, apply, list_files};
use crate::ops::init::{first_run, name_machine};
use crate::ops::settings;
use crate::proc::Running;
use crate::sync::{
    Choice, Conflict, Ctx, Prompts, RepoStatus, Session, SyncFailure, SyncOutcome, SyncPlan,
    run_sync, status,
};
use crate::tui::Event;
use crate::update::install::{Updated, install_latest};

/// Work for the engine.
#[derive(Debug)]
pub(crate) enum Job {
    /// Opens the data repository in the home directory, unless it does not exist.
    Open,
    FirstRun {
        url: String,
        machine_name: MachineName,
        theme: Appearance,
    },
    /// Saves the machine name, then opens the data repository.
    NameMachine(MachineName),
    /// Saves a new name for this machine in the open data repository.
    Rename(MachineName),
    /// Saves the theme in the open data repository.
    SetTheme(Appearance),
    Sync,
    /// Lists the files kumo offers and tracks, with these typed paths too.
    ListFiles(Vec<HomePath>),
    ApplyFiles(Changes),
    /// Reads a tracked file from the data repository to change its encryption.
    Inspect(EntryId),
    /// Changes the encryption of a tracked file and commits it.
    Convert(EntryId, Encryption),
    /// Installs the latest release of kumo when it is newer.
    Update,
}

/// A question the engine asks during a job.
#[derive(Debug)]
pub(crate) enum Question {
    Passphrase {
        retry: bool,
    },
    NewPassphrase,
    Confirm(SyncPlan),
    Choose(Conflict),
    /// Whether to remove these files, all the remote has, and set it up.
    RemoveFiles(Vec<String>),
}

/// The reply to a [`Question`]. `None` or `false` cancels.
#[derive(Debug)]
pub(crate) enum Answer {
    Passphrase(Option<SecretString>),
    NewPassphrase(Option<SecretString>),
    Confirm(bool),
    Choose(Option<Choice>),
    RemoveFiles(bool),
}

/// What the worker tells the drawing thread.
#[derive(Debug)]
pub(crate) enum FromWorker {
    Ask(Question),
    /// Whether the remote of the first run is public could not be checked. The job goes on.
    VisibilityUnknown,
    Done(Done),
}

/// The end of a job, with what was read of the status of the data repository.
#[derive(Debug)]
pub(crate) struct Done {
    pub(crate) outcome: Outcome,
    pub(crate) status: StatusRead,
}

/// The status of the data repository after a job.
#[derive(Debug)]
pub(crate) enum StatusRead {
    /// The data repository is not open.
    NotOpen,
    Read(RepoStatus),
    /// The data repository is open as `machine_name` but its status could not be read.
    Unread {
        machine_name: MachineName,
    },
}

#[derive(Debug)]
pub(crate) enum Outcome {
    /// The home directory has no data repository yet.
    NoDataRepo,
    /// The data repository is open. `merge_undone` when opening undid a merge an earlier run left
    /// unfinished.
    Opened {
        merge_undone: bool,
    },
    Synced(SyncOutcome),
    Files(Vec<FileRow>),
    FilesApplied(Applied),
    Inspected(Inspection),
    Converted(Converted),
    /// A setting of this machine is saved.
    Saved,
    Updated(Updated),
    /// The user cancelled a question of the first run, or of a job that asks before it reads or
    /// changes the files.
    Cancelled,
    Failed(Error),
    /// A sync failed after it had backed up home files.
    SyncFailed(Box<SyncFailure>),
}

/// The drawing thread's ends of the worker's channels.
#[derive(Debug)]
pub(crate) struct WorkerHandle {
    jobs: Sender<Job>,
    answers: Sender<Answer>,
    thread: JoinHandle<()>,
    running: Running,
}

impl WorkerHandle {
    pub(crate) fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    pub(crate) fn answer(&self, answer: Answer) {
        let _ = self.answers.send(answer);
    }

    /// Whether the worker is running a command that uses the network or a command of an update.
    pub(crate) fn uses_network(&self) -> bool {
        self.running.is_active()
    }

    /// Closes the channels, which cancels a question being asked and ends the worker after its
    /// job, then waits for it.
    pub(crate) fn shut_down(self) {
        drop(self.jobs);
        drop(self.answers);
        let _ = self.thread.join();
    }

    /// Stops the command that [`WorkerHandle::uses_network`] reports and keeps the worker from
    /// starting another such command, closes the channels, then waits up to `limit` for the worker
    /// to end, discarding what it sends to `events`. Local git commands are not stopped; the worker
    /// ends when its current job does.
    pub(crate) fn stop(self, events: &Receiver<Event>, limit: Duration) {
        self.running.stop();
        drop(self.jobs);
        drop(self.answers);
        let deadline = Instant::now() + limit;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left) {
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = self.thread.join();
    }
}

/// Starts the worker. It sends its questions and results to `events`, and drops its senders when
/// it stops, including after a panic.
pub(crate) fn spawn(env: Env, kdf: KdfParams, events: Sender<Event>) -> WorkerHandle {
    let (jobs, job_receiver) = mpsc::channel();
    let (answers, answer_receiver) = mpsc::channel();
    let running = Running::default();
    let worker = Worker {
        env,
        kdf,
        running: running.clone(),
        ctx: None,
        session: Session::default(),
        prompts: ChannelPrompts {
            events: events.clone(),
            answers: answer_receiver,
        },
        events,
    };
    let thread = thread::spawn(move || worker.run(&job_receiver));
    WorkerHandle {
        jobs,
        answers,
        thread,
        running,
    }
}

struct Worker {
    env: Env,
    kdf: KdfParams,
    /// Stops the commands that use the network and the commands of an update.
    running: Running,
    /// The open data repository, which holds its lock.
    ctx: Option<Ctx>,
    session: Session,
    prompts: ChannelPrompts,
    events: Sender<Event>,
}

impl Worker {
    fn run(mut self, jobs: &Receiver<Job>) {
        for job in jobs {
            let outcome = self.handle(job);
            let status = match self.ctx.as_ref() {
                None => StatusRead::NotOpen,
                Some(ctx) => match status(ctx) {
                    Ok(status) => StatusRead::Read(status),
                    Err(_) => StatusRead::Unread {
                        machine_name: ctx.machine_name().clone(),
                    },
                },
            };
            let event = Event::from(FromWorker::Done(Done { outcome, status }));
            if self.events.send(event).is_err() {
                break;
            }
        }
    }

    fn handle(&mut self, job: Job) -> Outcome {
        match job {
            Job::Open => self.open(),
            Job::FirstRun {
                url,
                machine_name,
                theme,
            } => match first_run(
                &self.env,
                self.kdf,
                &url,
                machine_name,
                Some(theme),
                &self.running,
                &mut self.prompts,
            ) {
                Ok(Some(ctx)) => {
                    self.ctx = Some(ctx);
                    Outcome::Opened {
                        merge_undone: false,
                    }
                }
                Ok(None) => Outcome::Cancelled,
                Err(e) => Outcome::Failed(e),
            },
            Job::NameMachine(machine_name) => match name_machine(&self.env, machine_name) {
                Ok(()) => self.open(),
                Err(e) => Outcome::Failed(e),
            },
            Job::Rename(name) => {
                let ctx = self.ctx.as_mut().expect(OPEN_FIRST);
                saved(settings::rename(ctx, name))
            }
            Job::SetTheme(theme) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                saved(settings::set_theme(ctx, theme))
            }
            Job::Sync => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                synced(run_sync(ctx, &mut self.session, &mut self.prompts))
            }
            Job::ListFiles(typed) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                match list_files(ctx, &typed) {
                    Ok(rows) => Outcome::Files(rows),
                    Err(e) => Outcome::Failed(e),
                }
            }
            Job::ApplyFiles(changes) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                let result = apply(ctx, &mut self.session, &mut self.prompts, &changes);
                answered(result, Outcome::FilesApplied)
            }
            Job::Inspect(id) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                let result = convert::inspect(ctx, &mut self.session, &mut self.prompts, id);
                answered(result, Outcome::Inspected)
            }
            Job::Convert(id, to) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                let result = convert::convert(ctx, &mut self.session, &mut self.prompts, id, &to);
                answered(result, Outcome::Converted)
            }
            Job::Update => match install_latest(&self.env, &self.running) {
                Ok(updated) => Outcome::Updated(updated),
                Err(e) => Outcome::Failed(e),
            },
        }
    }

    fn open(&mut self) -> Outcome {
        match root::is_set_up(&self.env.paths()) {
            Ok(true) => {}
            Ok(false) => return Outcome::NoDataRepo,
            Err(e) => return Outcome::Failed(e),
        }
        match Ctx::open(&self.env, self.kdf, &self.running) {
            Ok(ctx) => {
                let merge_undone = ctx.merge_undone();
                self.ctx = Some(ctx);
                Outcome::Opened { merge_undone }
            }
            Err(e) => Outcome::Failed(e),
        }
    }
}

/// The drawing thread sends sync, file and settings jobs only after the data repository is open.
const OPEN_FIRST: &str = "the data repository is open";

fn saved(result: crate::Result<()>) -> Outcome {
    match result {
        Ok(()) => Outcome::Saved,
        Err(e) => Outcome::Failed(e),
    }
}

/// The outcome of a sync: a failure with backups keeps them, a failure without is a plain failure.
fn synced(result: std::result::Result<SyncOutcome, Box<SyncFailure>>) -> Outcome {
    match result {
        Ok(outcome) => Outcome::Synced(outcome),
        Err(failure) if failure.backups.is_none() => Outcome::Failed(failure.error),
        Err(failure) => Outcome::SyncFailed(failure),
    }
}

/// The outcome of a job whose engine call returns `None` when the user cancels: `done` of what it
/// returns otherwise.
fn answered<T>(result: crate::Result<Option<T>>, done: fn(T) -> Outcome) -> Outcome {
    match result {
        Ok(Some(value)) => done(value),
        Ok(None) => Outcome::Cancelled,
        Err(e) => Outcome::Failed(e),
    }
}

/// [`Prompts`] that send each question to the drawing thread and wait for its answer. A closed
/// channel, or an answer to another question, cancels.
#[derive(Debug)]
struct ChannelPrompts {
    events: Sender<Event>,
    answers: Receiver<Answer>,
}

impl ChannelPrompts {
    fn ask(&mut self, question: Question) -> Option<Answer> {
        self.events
            .send(Event::from(FromWorker::Ask(question)))
            .ok()?;
        self.answers.recv().ok()
    }
}

impl Prompts for ChannelPrompts {
    fn passphrase(&mut self, retry: bool) -> Option<SecretString> {
        match self.ask(Question::Passphrase { retry }) {
            Some(Answer::Passphrase(passphrase)) => passphrase,
            _ => None,
        }
    }

    fn new_passphrase(&mut self) -> Option<SecretString> {
        match self.ask(Question::NewPassphrase) {
            Some(Answer::NewPassphrase(passphrase)) => passphrase,
            _ => None,
        }
    }

    fn confirm(&mut self, plan: &SyncPlan) -> bool {
        matches!(
            self.ask(Question::Confirm(plan.clone())),
            Some(Answer::Confirm(true))
        )
    }

    fn choose(&mut self, conflict: &Conflict) -> Option<Choice> {
        match self.ask(Question::Choose(conflict.clone())) {
            Some(Answer::Choose(choice)) => choice,
            _ => None,
        }
    }

    fn remove_files(&mut self, files: &[String]) -> bool {
        matches!(
            self.ask(Question::RemoveFiles(files.to_vec())),
            Some(Answer::RemoveFiles(true))
        )
    }

    fn visibility_unknown(&mut self) {
        let _ = self.events.send(Event::from(FromWorker::VisibilityUnknown));
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::UNIX_EPOCH;

    use secrecy::ExposeSecret;

    use super::*;
    use crate::config::Config;
    use crate::env::Clock;
    use crate::sync::ConflictKind;
    use crate::tui::testing;

    /// Prompts, and the other ends of their channels.
    fn prompts() -> (ChannelPrompts, Receiver<Event>, Sender<Answer>) {
        let (events, event_receiver) = mpsc::channel();
        let (answers, answer_receiver) = mpsc::channel();
        let prompts = ChannelPrompts {
            events,
            answers: answer_receiver,
        };
        (prompts, event_receiver, answers)
    }

    fn question(events: &Receiver<Event>) -> Question {
        match events.recv().unwrap() {
            Event::Worker(event) => match *event {
                FromWorker::Ask(question) => question,
                other => panic!("expected a question, got {other:?}"),
            },
            other => panic!("expected a question, got {other:?}"),
        }
    }

    #[test]
    fn questions_wait_for_their_answers() {
        let (mut prompts, events, answers) = prompts();
        let asking = thread::spawn(move || {
            let passphrase = prompts
                .passphrase(true)
                .map(|p| p.expose_secret().to_owned());
            let plan = SyncPlan {
                send: vec!["~/.zshrc".parse().unwrap()],
                ..SyncPlan::default()
            };
            (passphrase, prompts.confirm(&plan))
        });
        assert!(matches!(
            question(&events),
            Question::Passphrase { retry: true }
        ));
        answers
            .send(Answer::Passphrase(Some(SecretString::from("p"))))
            .unwrap();
        match question(&events) {
            Question::Confirm(plan) => assert_eq!(plan.send.len(), 1),
            other => panic!("expected a confirmation, got {other:?}"),
        }
        answers.send(Answer::Confirm(true)).unwrap();
        assert_eq!(asking.join().unwrap(), (Some("p".to_owned()), true));
    }

    #[test]
    fn a_failed_sync_keeps_its_backups_only_when_it_made_some() {
        let failed = |backups| {
            synced(Err(Box::new(SyncFailure {
                error: Error::NothingToCommit,
                backups,
            })))
        };
        assert!(matches!(
            failed(None),
            Outcome::Failed(Error::NothingToCommit)
        ));
        let made = crate::sync::BackupReport {
            folder: "20231114T221320Z".to_owned(),
            count: 1,
        };
        assert!(matches!(
            failed(Some(made.clone())),
            Outcome::SyncFailed(failure) if failure.backups == Some(made)
        ));
        assert!(matches!(
            synced(Ok(SyncOutcome::UpToDate)),
            Outcome::Synced(SyncOutcome::UpToDate)
        ));
    }

    #[test]
    fn cancelling_the_files_is_not_a_failure() {
        let done = Applied {
            untracked: vec!["~/.zshrc".parse().unwrap()],
            added: Vec::new(),
        };
        assert!(matches!(
            answered(Ok(Some(done.clone())), Outcome::FilesApplied),
            Outcome::FilesApplied(a) if a == done
        ));
        assert!(matches!(
            answered::<Applied>(Ok(None), Outcome::FilesApplied),
            Outcome::Cancelled
        ));
        assert!(matches!(
            answered::<Applied>(
                Err(Error::PassphraseTooShort { min: 12 }),
                Outcome::FilesApplied
            ),
            Outcome::Failed(Error::PassphraseTooShort { min: 12 })
        ));

        let converted = Converted {
            id: testing::tracked_id(),
            path: "~/.zshrc".parse().unwrap(),
            from: Encryption::File,
            to: Encryption::None,
        };
        assert!(matches!(
            answered(Ok(Some(converted.clone())), Outcome::Converted),
            Outcome::Converted(c) if c == converted
        ));
        assert!(matches!(
            answered::<Inspection>(Ok(None), Outcome::Inspected),
            Outcome::Cancelled
        ));
        assert!(matches!(
            answered::<Converted>(Err(Error::NothingToCommit), Outcome::Converted),
            Outcome::Failed(Error::NothingToCommit)
        ));
    }

    /// The outcome of the next job the worker finishes.
    fn next_done(events: &Receiver<Event>) -> Done {
        match events.recv().unwrap() {
            Event::Worker(event) => match *event {
                FromWorker::Done(done) => done,
                other => panic!("expected a result, got {other:?}"),
            },
            other => panic!("expected a result, got {other:?}"),
        }
    }

    /// An environment at `home` whose git ignores the user's and the system's config and commits
    /// as a test identity.
    fn test_env(home: &Path) -> Env {
        let isolated = [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_COUNT", "2"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", "Test"),
            ("GIT_CONFIG_KEY_1", "user.email"),
            ("GIT_CONFIG_VALUE_1", "test@example.com"),
        ];
        Env {
            home: home.to_path_buf(),
            clock: Clock::Fixed(UNIX_EPOCH),
            git_env: isolated.map(|(k, v)| (k.into(), v.into())).to_vec(),
            curl_env: Vec::new(),
            current_exe: None,
        }
    }

    #[test]
    fn open_reports_a_missing_or_broken_data_repository() {
        let home = tempfile::tempdir().unwrap();
        let env = test_env(home.path());
        let (events_tx, events) = mpsc::channel();
        let worker = spawn(env, KdfParams::default(), events_tx);

        worker.send(Job::Open);
        let done = next_done(&events);
        assert!(matches!(done.outcome, Outcome::NoDataRepo));
        assert!(matches!(done.status, StatusRead::NotOpen));

        std::fs::create_dir(home.path().join(".kumo")).unwrap();
        worker.send(Job::Open);
        assert!(matches!(next_done(&events).outcome, Outcome::NoDataRepo));

        for name in ["notes", "repo"] {
            let path = home.path().join(".kumo").join(name);
            std::fs::create_dir(&path).unwrap();
            worker.send(Job::Open);
            assert!(matches!(
                next_done(&events).outcome,
                Outcome::Failed(Error::LocalNotADataRepo)
            ));
            std::fs::remove_dir(&path).unwrap();
        }
        worker.shut_down();
    }

    #[test]
    fn stop_with_no_network_command_drains_and_joins_the_worker() {
        let home = tempfile::tempdir().unwrap();
        let (events_tx, events) = mpsc::channel();
        let worker = spawn(test_env(home.path()), KdfParams::default(), events_tx);
        let running = worker.running.clone();
        worker.send(Job::Open);
        let started = Instant::now();
        worker.stop(&events, Duration::from_secs(10));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(
            events.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        let git = crate::git::Git::new(home.path(), &[]).with_running(&running);
        assert!(matches!(git.push(), Err(Error::Quitting)));
    }

    #[test]
    fn settings_are_saved_on_the_open_data_repository() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let remote = dir.path().join("remote.git");
        let created = std::process::Command::new("git")
            .args(["init", "--quiet", "--bare", "-b", "main"])
            .arg(&remote)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap();
        assert!(created.success());
        let env = test_env(&home);
        let config = env.paths().config;
        let (events_tx, events) = mpsc::channel();
        let worker = spawn(env, KdfParams::default(), events_tx);

        worker.send(Job::FirstRun {
            url: remote.to_str().unwrap().to_owned(),
            machine_name: "Test A".parse().unwrap(),
            theme: Appearance::Light,
        });
        let done = next_done(&events);
        assert!(matches!(done.outcome, Outcome::Opened { .. }), "{done:?}");
        let saved = Config::load(&config).unwrap().unwrap();
        assert_eq!(saved.theme, Some(Appearance::Light));

        // Each save is done, with the status read and the machine name `Renamed`.
        let saved_as_renamed = |done: &Done| {
            assert!(matches!(done.outcome, Outcome::Saved), "{done:?}");
            assert!(
                matches!(&done.status, StatusRead::Read(status) if status.machine_name.as_str() == "Renamed"),
                "{done:?}"
            );
        };
        worker.send(Job::Rename("Renamed".parse().unwrap()));
        saved_as_renamed(&next_done(&events));

        worker.send(Job::SetTheme(Appearance::Dark));
        saved_as_renamed(&next_done(&events));
        let saved = Config::load(&config).unwrap().unwrap();
        assert_eq!(saved.machine.as_str(), "Renamed");
        assert_eq!(saved.theme, Some(Appearance::Dark));

        std::fs::remove_file(&config).unwrap();
        worker.send(Job::SetTheme(Appearance::Light));
        assert!(matches!(
            next_done(&events).outcome,
            Outcome::Failed(Error::MachineNotSet)
        ));
        worker.shut_down();
    }

    /// Runs git in `dir` with the environment of `env`.
    fn run_git(env: &Env, dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .envs(env.git_env.iter().map(|(name, value)| (name, value)))
            .status()
            .unwrap();
        assert!(status.success(), "{args:?}");
    }

    #[test]
    fn the_first_run_asks_about_the_files_of_the_remote_and_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let remote = dir.path().join("remote");
        std::fs::create_dir(&home).unwrap();
        std::fs::create_dir(&remote).unwrap();
        let env = test_env(&home);
        run_git(&env, &remote, &["init", "--quiet", "-b", "main"]);
        std::fs::write(remote.join("README"), "hello\n").unwrap();
        run_git(&env, &remote, &["add", "README"]);
        run_git(&env, &remote, &["commit", "--quiet", "-m", "First"]);
        run_git(&env, &remote, &["config", "core.bare", "true"]);
        let (events_tx, events) = mpsc::channel();
        let worker = spawn(env, KdfParams::default(), events_tx);

        // A git child process of another test can hold a just-released lock briefly.
        let deadline = Instant::now() + Duration::from_secs(2);
        let start_first_run = || loop {
            worker.send(Job::FirstRun {
                url: remote.to_str().unwrap().to_owned(),
                machine_name: "Test A".parse().unwrap(),
                theme: Appearance::Light,
            });
            let Event::Worker(event) = events.recv().unwrap() else {
                panic!("expected an event of the worker");
            };
            match *event {
                FromWorker::Done(Done {
                    outcome: Outcome::Failed(Error::Locked { .. }),
                    ..
                }) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
                event => return event,
            }
        };

        for agree in [false, true] {
            match start_first_run() {
                FromWorker::Ask(Question::RemoveFiles(files)) => assert_eq!(files, ["README"]),
                other => panic!("expected the files, got {other:?}"),
            }
            worker.answer(Answer::RemoveFiles(agree));
            let done = next_done(&events);
            if agree {
                assert!(matches!(done.outcome, Outcome::Opened { .. }), "{done:?}");
            } else {
                assert!(matches!(done.outcome, Outcome::Cancelled), "{done:?}");
                assert!(matches!(done.status, StatusRead::NotOpen));
            }
        }
        worker.shut_down();
    }

    #[test]
    fn an_unknown_visibility_is_sent_without_waiting_for_an_answer() {
        let (mut prompts, events, _answers) = prompts();
        prompts.visibility_unknown();
        assert!(matches!(
            events.try_recv(),
            Ok(Event::Worker(event)) if matches!(*event, FromWorker::VisibilityUnknown)
        ));
    }

    #[test]
    fn another_answer_or_a_closed_channel_cancels() {
        let (mut prompts, events, answers) = prompts();
        answers.send(Answer::Confirm(true)).unwrap();
        assert!(prompts.new_passphrase().is_none());
        assert!(matches!(question(&events), Question::NewPassphrase));
        drop(answers);
        assert!(prompts.passphrase(false).is_none());
        assert!(!prompts.confirm(&SyncPlan::default()));
        assert!(!prompts.remove_files(&["README".to_owned()]));
        let conflict = testing::conflict(ConflictKind::Home, None, Some(b"secret"));
        assert!(prompts.choose(&conflict).is_none());
        assert!(!format!("{conflict:?}").contains("secret"));
    }
}

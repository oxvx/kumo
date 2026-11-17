//! The thread that runs the engine. It owns the [`Ctx`] and the [`Session`], takes one [`Job`] at a
//! time and asks its questions through the drawing thread.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use crate::Error;
use crate::config::MachineName;
use crate::crypto::SecretString;
use crate::crypto::kdf::KdfParams;
use crate::env::Env;
use crate::fs;
use crate::fs::home::HomePath;
use crate::ops::files::{Applied, Changes, FileRow, apply, list_files};
use crate::ops::init::{first_run, name_machine};
use crate::sync::{
    Choice, Conflict, Ctx, Prompts, RepoStatus, Session, SyncOutcome, SyncPlan, run_sync, status,
};
use crate::tui::Event;

/// Work for the engine.
#[derive(Debug)]
pub(crate) enum Job {
    /// Opens the data repository in the home directory, unless it does not exist.
    Open,
    FirstRun {
        url: String,
        machine_name: MachineName,
    },
    /// Saves the machine name, then opens the data repository.
    NameMachine(MachineName),
    Sync,
    /// Lists the files kumo offers and tracks, with these paths too.
    ListFiles(Vec<HomePath>),
    ApplyFiles(Changes),
}

/// A question the engine asks during a job.
#[derive(Debug)]
pub(crate) enum Question {
    Passphrase { retry: bool },
    NewPassphrase,
    Confirm(SyncPlan),
    Resolve(Conflict),
}

/// The reply to a [`Question`]. `None` or `false` cancels.
#[derive(Debug)]
pub(crate) enum Answer {
    Passphrase(Option<SecretString>),
    NewPassphrase(Option<SecretString>),
    Confirm(bool),
    Resolve(Option<Choice>),
}

/// What the worker tells the drawing thread.
#[derive(Debug)]
pub(crate) enum FromWorker {
    Ask(Question),
    Done(Done),
}

/// The end of a job, with the status of the data repository when it is open.
#[derive(Debug)]
pub(crate) struct Done {
    pub(crate) outcome: Outcome,
    pub(crate) status: Option<RepoStatus>,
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
    /// The user cancelled applying the files.
    Cancelled,
    Failed(Error),
}

/// The drawing thread's ends of the worker's channels.
#[derive(Debug)]
pub(crate) struct WorkerHandle {
    jobs: Sender<Job>,
    answers: Sender<Answer>,
    thread: JoinHandle<()>,
}

impl WorkerHandle {
    pub(crate) fn send(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    pub(crate) fn answer(&self, answer: Answer) {
        let _ = self.answers.send(answer);
    }

    /// Closes the channels, which cancels a question being asked and ends the worker after its
    /// job, then waits for it.
    pub(crate) fn shut_down(self) {
        drop(self.jobs);
        drop(self.answers);
        let _ = self.thread.join();
    }
}

/// Starts the worker. It sends its questions and results to `events`, and drops its senders when
/// it stops, including after a panic.
pub(crate) fn spawn(env: Env, kdf: KdfParams, events: Sender<Event>) -> WorkerHandle {
    let (jobs, job_receiver) = mpsc::channel();
    let (answers, answer_receiver) = mpsc::channel();
    let worker = Worker {
        env,
        kdf,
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
    }
}

struct Worker {
    env: Env,
    kdf: KdfParams,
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
            let status = self.ctx.as_ref().and_then(|ctx| status(ctx).ok());
            let event = Event::Worker(FromWorker::Done(Done { outcome, status }));
            if self.events.send(event).is_err() {
                break;
            }
        }
    }

    fn handle(&mut self, job: Job) -> Outcome {
        match job {
            Job::Open => self.open(),
            Job::FirstRun { url, machine_name } => {
                match first_run(&self.env, self.kdf, &url, machine_name) {
                    Ok(ctx) => {
                        self.ctx = Some(ctx);
                        Outcome::Opened {
                            merge_undone: false,
                        }
                    }
                    Err(e) => Outcome::Failed(e),
                }
            }
            Job::NameMachine(machine_name) => match name_machine(&self.env, machine_name) {
                Ok(()) => self.open(),
                Err(e) => Outcome::Failed(e),
            },
            Job::Sync => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                match run_sync(ctx, &mut self.session, &mut self.prompts) {
                    Ok(outcome) => Outcome::Synced(outcome),
                    Err(e) => Outcome::Failed(e),
                }
            }
            Job::ListFiles(extra) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                match list_files(ctx, &extra) {
                    Ok(rows) => Outcome::Files(rows),
                    Err(e) => Outcome::Failed(e),
                }
            }
            Job::ApplyFiles(changes) => {
                let ctx = self.ctx.as_ref().expect(OPEN_FIRST);
                applied(apply(ctx, &mut self.session, &mut self.prompts, &changes))
            }
        }
    }

    fn open(&mut self) -> Outcome {
        match fs::exists_no_follow(&self.env.paths().data_repo) {
            Ok(true) => {}
            Ok(false) => return Outcome::NoDataRepo,
            Err(e) => return Outcome::Failed(e),
        }
        match Ctx::open(&self.env, self.kdf) {
            Ok(ctx) => {
                let merge_undone = ctx.merge_undone();
                self.ctx = Some(ctx);
                Outcome::Opened { merge_undone }
            }
            Err(e) => Outcome::Failed(e),
        }
    }
}

/// The drawing thread sends sync and file jobs only after the data repository is open.
const OPEN_FIRST: &str = "the data repository is open";

/// The outcome of applying the files. `None` from the engine is the user cancelling.
fn applied(result: crate::Result<Option<Applied>>) -> Outcome {
    match result {
        Ok(Some(applied)) => Outcome::FilesApplied(applied),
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
            .send(Event::Worker(FromWorker::Ask(question)))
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

    fn resolve(&mut self, conflict: &Conflict) -> Option<Choice> {
        match self.ask(Question::Resolve(conflict.clone())) {
            Some(Answer::Resolve(choice)) => choice,
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use secrecy::ExposeSecret;

    use super::*;
    use crate::env::Clock;

    /// Prompts on another thread, and this thread's ends of their channels.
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
            Event::Worker(FromWorker::Ask(question)) => question,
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
    fn cancelling_the_files_is_not_a_failure() {
        let done = Applied {
            untracked: vec!["~/.zshrc".parse().unwrap()],
            added: Vec::new(),
        };
        assert!(matches!(
            applied(Ok(Some(done.clone()))),
            Outcome::FilesApplied(a) if a == done
        ));
        assert!(matches!(applied(Ok(None)), Outcome::Cancelled));
        assert!(matches!(
            applied(Err(Error::EmptyPassphrase)),
            Outcome::Failed(Error::EmptyPassphrase)
        ));
    }

    /// The outcome of the next job the worker finishes.
    fn next_done(events: &Receiver<Event>) -> Done {
        match events.recv().unwrap() {
            Event::Worker(FromWorker::Done(done)) => done,
            other => panic!("expected a result, got {other:?}"),
        }
    }

    #[test]
    fn open_reports_a_missing_or_broken_data_repository() {
        let home = tempfile::tempdir().unwrap();
        let isolated = [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
        ];
        let env = Env {
            home: home.path().to_path_buf(),
            clock: Clock::Fixed(UNIX_EPOCH),
            git_env: isolated.map(|(k, v)| (k.into(), v.into())).to_vec(),
        };
        let (events_tx, events) = mpsc::channel();
        let worker = spawn(env, KdfParams::default(), events_tx);

        worker.send(Job::Open);
        let done = next_done(&events);
        assert!(matches!(done.outcome, Outcome::NoDataRepo));
        assert!(done.status.is_none());

        std::fs::create_dir(home.path().join(".kumo")).unwrap();
        worker.send(Job::Open);
        assert!(matches!(
            next_done(&events).outcome,
            Outcome::Failed(Error::Io { .. })
        ));
        worker.shut_down();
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
        let conflict = Conflict {
            kind: crate::sync::ConflictKind::Home,
            mine: None,
            theirs: Some(crate::sync::Version {
                entry: crate::data::entry::Entry {
                    path: "~/.zshrc".parse().unwrap(),
                    permissions: "0600".parse().unwrap(),
                    encryption: crate::data::entry::Encryption::File,
                },
                bytes: b"secret".to_vec(),
            }),
        };
        assert!(prompts.resolve(&conflict).is_none());
        assert!(!format!("{conflict:?}").contains("secret"));
    }
}

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use secrecy::ExposeSecret;

use super::*;
use crate::sync::SyncOutcome;

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ch(c: char) -> Event {
    key(KeyCode::Char(c))
}

fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn typed(app: &mut App, text: &str) {
    for c in text.chars() {
        assert!(app.update(ch(c)).is_none(), "{c}");
    }
}

fn done(outcome: Outcome) -> Event {
    Event::Worker(FromWorker::Done(Done {
        outcome,
        status: None,
    }))
}

fn asked(question: Question) -> Event {
    Event::Worker(FromWorker::Ask(question))
}

/// An app whose data repository is open, on the menu, with no notes left.
fn opened() -> App {
    let mut app = App::new("Mac".to_owned());
    app.start();
    assert!(app.update(done(Outcome::Opened)).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(app.take_notes(), [Note::Banner]);
    app
}

/// An app syncing, asked `question`.
fn asking(question: Question) -> App {
    let mut app = opened();
    assert!(matches!(app.update(ch('s')), Some(Effect::Run(Job::Sync))));
    assert!(app.update(asked(question)).is_none());
    app
}

#[test]
fn starts_by_opening_the_data_repository() {
    let mut app = App::new("Mac".to_owned());
    assert!(matches!(app.start(), Effect::Run(Job::Open)));
    assert!(matches!(app.screen(), Screen::Busy(_)));
}

#[test]
fn a_missing_data_repository_asks_for_the_remote() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.take_notes();
    app.update(done(Outcome::NoDataRepo));
    let Screen::FirstRun(form) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(form.machine_name.text(), "Mac");
    assert_eq!(form.focus, FirstRunField::Url);
    assert_eq!(
        app.take_notes()[0],
        Note::Heading("Set up kumo on this machine")
    );
}

#[test]
fn the_first_run_needs_a_url_and_a_valid_name() {
    let mut app = App::new(String::new());
    app.start();
    app.update(done(Outcome::NoDataRepo));
    app.take_notes();
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert_eq!(
        app.take_notes(),
        [Note::Failed("Enter the remote URL.".to_owned())]
    );
    typed(&mut app, "/tmp/remote.git ");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(app.update(key(KeyCode::Enter)).is_none());
    let Screen::FirstRun(form) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(form.focus, FirstRunField::MachineName);
    let notes = app.take_notes();
    assert!(matches!(notes[..], [Note::Failed(_), ..]), "{notes:?}");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert_eq!(app.take_notes(), notes);
    let Screen::FirstRun(form) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(form.url.text(), "/tmp/remote.git ");

    typed(&mut app, "Work Mac");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::FirstRun { url, machine_name })) => {
            assert_eq!(url, "/tmp/remote.git");
            assert_eq!(machine_name.as_str(), "Work Mac");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        app.take_notes(),
        [
            Note::entered("Remote URL", "/tmp/remote.git"),
            Note::entered("Machine name", "Work Mac")
        ]
    );
    app.update(done(Outcome::Failed(Error::NotADataRepo)));
    let Screen::FirstRun(form) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(form.url.text(), "/tmp/remote.git ");
    assert!(matches!(app.take_notes()[0], Note::Failed(_)));
}

#[test]
fn a_missing_machine_name_is_asked_again() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    assert!(matches!(app.screen(), Screen::NameMachine { .. }));
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::NameMachine(name))) => assert_eq!(name.as_str(), "Mac"),
        other => panic!("{other:?}"),
    }
    app.update(done(Outcome::Failed(Error::OperationInProgress("merge"))));
    assert!(matches!(app.screen(), Screen::Stopped));
}

#[test]
fn the_remote_url_is_noted_without_credentials() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.update(done(Outcome::NoDataRepo));
    app.take_notes();
    typed(&mut app, "https://me:token@example.com/me/dots.git");
    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_notes()[0],
        Note::entered("Remote URL", "https://***@example.com/me/dots.git")
    );
}

#[test]
fn a_failed_open_stops_until_r() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.take_notes();
    let locked = Error::Locked {
        path: "/h/.kumo/.git/kumo/lock".into(),
    };
    app.update(done(Outcome::Failed(locked)));
    assert!(matches!(app.screen(), Screen::Stopped));
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Open ~/.kumo"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
    assert!(matches!(notes.last(), Some(Note::Hint(_))), "{notes:?}");
    assert!(app.update(ch('x')).is_none());
    assert!(matches!(app.update(ch('r')), Some(Effect::Run(Job::Open))));
}

#[test]
fn the_menu_moves_and_chooses() {
    let mut app = opened();
    app.update(key(KeyCode::Left));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Quit)));
    app.update(key(KeyCode::Right));
    app.update(key(KeyCode::Right));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(app.screen(), Screen::Files { .. }));
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);
    assert!(matches!(app.update(ch('q')), Some(Effect::Quit)));
}

#[test]
fn the_files_screen_adds_a_valid_path() {
    let mut app = opened();
    app.update(ch('f'));
    typed(&mut app, ".kumo/x");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    let Screen::Files { input, .. } = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(input.text(), "~/.kumo/x");
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Add a file"));
    assert!(matches!(notes[1..], [Note::Failed(_), ..]), "{notes:?}");
    assert!(
        !notes
            .iter()
            .any(|note| matches!(note, Note::Entered { .. }))
    );
    for _ in 0..".kumo/x".len() {
        app.update(key(KeyCode::Backspace));
    }
    typed(&mut app, ".zshrc");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::Add(path))) => assert_eq!(path.as_str(), "~/.zshrc"),
        other => panic!("{other:?}"),
    }
    app.update(done(Outcome::Added("~/.zshrc".parse().unwrap())));
    assert!(matches!(app.screen(), Screen::Menu(_)));
    assert_eq!(
        app.take_notes()[..2],
        [
            Note::entered("Path", "~/.zshrc"),
            Note::Done("Added ~/.zshrc.".to_owned())
        ]
    );
}

#[test]
fn the_files_heading_is_noted_once_and_only_after_a_submit() {
    let mut app = opened();
    app.update(ch('f'));
    app.update(key(KeyCode::Esc));
    assert_eq!(app.take_notes(), []);
    app.update(ch('f'));
    typed(&mut app, ".zshrc");
    app.update(key(KeyCode::Enter));
    assert_eq!(app.take_notes()[0], Note::Heading("Add a file"));
}

#[test]
fn a_cancelled_add_goes_back_to_the_menu() {
    let mut app = opened();
    app.update(ch('f'));
    typed(&mut app, ".zshrc");
    app.update(key(KeyCode::Enter));
    app.take_notes();
    app.update(done(Outcome::Cancelled));
    assert!(matches!(app.screen(), Screen::Menu(_)));
    assert!(matches!(&app.take_notes()[..], [Note::Info(_)]));
}

#[test]
fn a_passphrase_is_answered_as_a_secret_and_noted_masked() {
    let mut app = asking(Question::Passphrase { retry: false });
    assert!(app.update(key(KeyCode::Enter)).is_none());
    typed(&mut app, "secret");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::Passphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), "secret");
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(app.screen(), Screen::Busy(_)));
    assert_eq!(
        app.take_notes(),
        [Note::Heading("Sync"), Note::entered("Passphrase", "••••••")]
    );
}

#[test]
fn a_retry_notes_the_wrong_passphrase() {
    let mut app = asking(Question::Passphrase { retry: true });
    assert!(matches!(
        &app.take_notes()[..],
        [Note::Heading(_), Note::Failed(_)]
    ));
}

#[test]
fn esc_cancels_a_question() {
    let mut app = asking(Question::Passphrase { retry: false });
    assert!(matches!(
        app.update(key(KeyCode::Esc)),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    for code in [KeyCode::Esc, KeyCode::Char('n')] {
        let mut app = asking(Question::Confirm(SyncPlan::default()));
        app.take_notes();
        assert!(matches!(
            app.update(key(code)),
            Some(Effect::Answer(Answer::Confirm(false)))
        ));
        assert_eq!(
            app.take_notes(),
            [Note::entered("Sync these changes?", "no")]
        );
    }
}

#[test]
fn a_plan_that_only_pushes_notes_only_the_commits() {
    let plan = SyncPlan {
        divergence: Some(crate::git::Divergence {
            ahead: 1,
            behind: 0,
        }),
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("1 commit to push · 0 commits to pull".to_owned())
        ]
    );
}

#[test]
fn a_plan_is_noted_before_the_confirmation() {
    let plan = SyncPlan {
        send: vec!["~/.a".parse().unwrap()],
        receive: vec!["~/.b".parse().unwrap()],
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    let notes = app.take_notes();
    assert_eq!(
        notes[1..4],
        [
            Note::Info("1 send · 1 receive · 0 forget".to_owned()),
            Note::Detail("send    ~/.a".to_owned()),
            Note::Detail("receive ~/.b".to_owned()),
        ]
    );
    assert!(app.update(ch('x')).is_none());
    assert!(matches!(
        app.update(ch('y')),
        Some(Effect::Answer(Answer::Confirm(true)))
    ));
    assert_eq!(
        app.take_notes(),
        [Note::entered("Sync these changes?", "yes")]
    );
}

#[test]
fn a_new_passphrase_must_be_typed_twice_alike() {
    let mut app = asking(Question::NewPassphrase);
    app.take_notes();
    typed(&mut app, "one");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    typed(&mut app, "two");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(
        app.screen(),
        Screen::Ask(Ask::NewPassphrase {
            confirming: false,
            ..
        })
    ));
    assert!(matches!(&app.take_notes()[..], [Note::Failed(_)]));
    typed(&mut app, "same");
    app.update(key(KeyCode::Enter));
    typed(&mut app, "same");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::NewPassphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), "same");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_sync_result_is_noted_and_goes_back_to_the_menu() {
    let mut app = opened();
    app.update(ch('s'));
    app.update(done(Outcome::Synced(SyncOutcome::UpToDate)));
    assert!(matches!(app.screen(), Screen::Menu(_)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Done("Already up to date.".to_owned())
        ]
    );
}

#[test]
fn ctrl_c_quits_when_idle() {
    assert!(matches!(opened().update(ctrl('c')), Some(Effect::Quit)));
}

#[test]
fn ctrl_c_during_a_question_cancels_it_then_quits() {
    let mut app = asking(Question::Passphrase { retry: false });
    app.take_notes();
    assert!(matches!(
        app.update(ctrl('c')),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    assert!(matches!(app.screen(), Screen::Busy("Quitting…")));
    assert!(matches!(app.take_notes()[..], [Note::Hint(_)]));
    assert!(matches!(
        app.update(asked(Question::Confirm(SyncPlan::default()))),
        Some(Effect::Answer(Answer::Confirm(false)))
    ));
    assert!(matches!(
        app.update(done(Outcome::Synced(SyncOutcome::Cancelled))),
        Some(Effect::Quit)
    ));
}

#[test]
fn a_result_that_ends_while_quitting_is_still_noted() {
    let mut app = opened();
    app.update(ch('s'));
    assert!(app.update(ctrl('c')).is_none());
    app.take_notes();
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::PushRejected))),
        Some(Effect::Quit)
    ));
    assert!(matches!(&app.take_notes()[..], [Note::Failed(_)]));
}

#[test]
fn a_second_ctrl_c_while_busy_quits_at_once() {
    let mut app = opened();
    app.update(ch('s'));
    app.take_notes();
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(app.take_notes()[..], [Note::Hint(_)]));
    assert!(matches!(app.update(ctrl('c')), Some(Effect::ForceQuit)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn the_machine_name_suggestion_drops_local() {
    assert_eq!(suggested_machine_name("Work-Mac.local"), "Work-Mac");
    assert_eq!(suggested_machine_name("plain"), "plain");
    assert_eq!(suggested_machine_name(""), "");
    assert_eq!(suggested_machine_name(&"a".repeat(65)), "");
}

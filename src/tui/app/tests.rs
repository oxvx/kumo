use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use secrecy::ExposeSecret;

use super::*;
use crate::data::entry::Encryption;
use crate::ops::files::Group;
use crate::sync::{ConflictKind, SyncOutcome};
use crate::tui::testing::{self, addable, file_row, file_rows, listing, tracked_id};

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

/// The end of a job, without a status.
fn done(outcome: Outcome) -> Event {
    testing::done(outcome, None)
}

fn asked(question: Question) -> Event {
    Event::Worker(FromWorker::Ask(question))
}

/// An app whose data repository is open, on the menu, with no notes left.
fn opened() -> App {
    let mut app = testing::on_menu(None);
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
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::ListFiles(extra))) if extra.is_empty()
    ));
    app.update(done(Outcome::Files(file_rows())));
    assert!(matches!(app.screen(), Screen::Files(_)));
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);
    assert!(matches!(app.update(ch('q')), Some(Effect::Quit)));
}

fn files_list(app: &App) -> &FileList {
    match app.screen() {
        Screen::Files(list) | Screen::ConfirmFiles(list) => list,
        other => panic!("{other:?}"),
    }
}

#[test]
fn marked_files_are_summed_up_warned_about_and_applied_in_one_job() {
    let mut app = listing(file_rows());
    assert!(app.update(key(KeyCode::Enter)).is_none(), "nothing marked");
    assert!(matches!(app.screen(), Screen::Files(_)));
    app.update(ch(' '));
    app.update(ch('j'));
    app.update(ch(' '));
    app.update(ch('e'));
    app.update(ch('j'));
    app.update(ch(' '));
    assert!(!files_list(&app).items[2].marked, "a missing file");

    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(app.screen(), Screen::ConfirmFiles(_)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Info("1 add · 1 stop tracking".to_owned()),
            Note::Detail("stop tracking ~/.zshrc".to_owned()),
            Note::Detail("add           ~/.gitconfig, not encrypted".to_owned()),
            Note::Warning(
                "~/.gitconfig is not encrypted and has names that look like secrets: token."
                    .to_owned()
            ),
            Note::Hint("Files you stop tracking stay in your home directory."),
            Note::Hint("To encrypt a file, answer n and press e on it."),
        ]
    );
    app.update(ch('n'));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::entered(APPLY_QUESTION, "no")]);
    assert!(files_list(&app).items[1].plain, "the marks stay");

    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_notes()[0],
        Note::Info("1 add · 1 stop tracking".to_owned())
    );
    let changes = match app.update(ch('y')) {
        Some(Effect::Run(Job::ApplyFiles(changes))) => changes,
        other => panic!("{other:?}"),
    };
    assert_eq!(changes.untrack, [tracked_id()]);
    assert_eq!(changes.add[0].encryption, Encryption::None);
    assert_eq!(app.take_notes(), [Note::entered(APPLY_QUESTION, "yes")]);

    let applied = crate::ops::files::Applied {
        untracked: vec!["~/.zshrc".parse().unwrap()],
        added: vec![(
            "000000000002".parse().unwrap(),
            "~/.gitconfig".parse().unwrap(),
        )],
    };
    app.update(done(Outcome::FilesApplied(applied)));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(
        app.take_notes()[..3],
        [
            Note::Done("Added ~/.gitconfig and stopped tracking ~/.zshrc.".to_owned()),
            Note::Detail("Added ~/.gitconfig".to_owned()),
            Note::Detail("Stopped tracking ~/.zshrc".to_owned()),
        ]
    );
}

#[test]
fn a_cancelled_apply_goes_back_to_the_list() {
    let mut app = listing(file_rows());
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.update(ch('y'));
    app.take_notes();
    app.update(done(Outcome::Cancelled));
    assert!(files_list(&app).items[0].marked);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::Info(report::CANCELLED.to_owned())]);
}

#[test]
fn a_typed_path_is_looked_up_then_marked() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    assert!(files_list(&app).on_custom());
    app.update(key(KeyCode::Enter));
    assert!(files_list(&app).field.is_some());
    typed(&mut app, ".kumo/x");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Files"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
    assert!(
        files_list(&app).field.is_some(),
        "a refused path keeps asking"
    );

    for _ in 0..".kumo/x".len() {
        app.update(key(KeyCode::Backspace));
    }
    typed(&mut app, ".a");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::ListFiles(extra))) => {
            assert_eq!(extra, ["~/.a".parse::<HomePath>().unwrap()]);
        }
        other => panic!("{other:?}"),
    }
    assert!(app.update(ch('j')).is_none(), "keys wait for the lookup");
    let mut rows = file_rows();
    rows.push(file_row(".a", Group::Other, addable(&[])));
    assert_eq!(app.working(), Some("Reading your files…"));
    app.update(done(Outcome::Files(rows)));
    let list = files_list(&app);
    assert_eq!(list.cursor, 3);
    assert!(list.items[3].adding());
    assert_eq!(
        app.take_notes(),
        [
            Note::entered("Path", "~/.a"),
            Note::Info("Marked ~/.a to add.".to_owned())
        ]
    );

    app.update(key(KeyCode::Enter));
    app.take_notes();
    app.update(ch('n'));
    app.update(ch('G'));
    app.update(ch(' '));
    app.take_notes();
    typed(&mut app, ".zshrc");
    assert!(app.update(key(KeyCode::Enter)).is_none(), "already listed");
    assert_eq!(files_list(&app).cursor, 0);
    assert_eq!(
        app.take_notes()[1],
        Note::Info("~/.zshrc is already tracked.".to_owned())
    );
}

#[test]
fn a_typed_path_that_does_not_exist_is_not_kept() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    typed(&mut app, ".nope");
    app.update(key(KeyCode::Enter));
    let mut rows = file_rows();
    rows.push(file_row(".nope", Group::Other, FileState::Missing));
    app.update(done(Outcome::Files(rows)));
    assert_eq!(files_list(&app).extra, Vec::<HomePath>::new());
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Failed("~/.nope does not exist.".to_owned()))
    );
}

#[test]
fn a_failed_listing_goes_back_to_the_menu() {
    let mut app = opened();
    app.update(ch('f'));
    app.update(done(Outcome::Failed(Error::NotADataRepo)));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Files"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
}

/// Types `rel` into the custom path field of `app` and submits it.
fn type_path(app: &mut App, rel: &str) -> Option<Effect> {
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    typed(app, rel);
    app.update(key(KeyCode::Enter))
}

#[test]
fn a_failed_lookup_keeps_the_list_and_drops_the_path() {
    let mut app = listing(file_rows());
    assert!(matches!(
        type_path(&mut app, ".a"),
        Some(Effect::Run(Job::ListFiles(_)))
    ));
    app.update(done(Outcome::Failed(Error::NotADataRepo)));
    let list = files_list(&app);
    assert_eq!(list.extra, Vec::<HomePath>::new());
    assert_eq!(list.items.len(), 3);
    assert!(matches!(app.take_notes().last(), Some(Note::Failed(_))));
}

#[test]
fn typed_paths_that_cannot_be_added_say_why() {
    let cases = [
        (
            FileState::SameFileAs("~/.zshrc".parse().unwrap()),
            "~/.x is the same file as ~/.zshrc, which is already tracked.",
        ),
        (
            FileState::Unreadable(Refusal::NotAFile),
            "~/.x is not a regular file.",
        ),
        (
            FileState::Unreadable(Refusal::TooLarge {
                limit: 10 * 1024 * 1024,
            }),
            "~/.x is larger than 10 MiB.",
        ),
        (
            FileState::Unreadable(Refusal::InDataRepository),
            "~/.x points into ~/.kumo.",
        ),
        (
            FileState::Unreadable(Refusal::Other("denied".to_owned())),
            "~/.x cannot be read: denied.",
        ),
    ];
    for (state, message) in cases {
        let mut app = listing(file_rows());
        type_path(&mut app, ".x");
        let mut rows = file_rows();
        rows.push(file_row(".x", Group::Other, state));
        app.update(done(Outcome::Files(rows)));
        assert_eq!(
            app.take_notes().last(),
            Some(&Note::Failed(message.to_owned()))
        );
        assert_eq!(files_list(&app).extra, Vec::<HomePath>::new());
    }
}

#[test]
fn esc_closes_the_path_field_then_leaves_the_list() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Esc));
    assert!(files_list(&app).field.is_none());
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn esc_on_the_apply_question_goes_back_to_the_list() {
    let mut app = listing(file_rows());
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.take_notes();
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::entered(APPLY_QUESTION, "no")]);
}

#[test]
fn a_failed_apply_reads_the_list_again_and_keeps_the_marks() {
    let mut app = listing(file_rows());
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.update(ch('y'));
    app.take_notes();
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::NotTracked))),
        Some(Effect::Run(Job::ListFiles(extra))) if extra.is_empty()
    ));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(matches!(app.take_notes()[0], Note::Failed(_)));
    assert_eq!(app.working(), Some("Reading your files…"));
    app.update(done(Outcome::Files(file_rows())));
    assert!(files_list(&app).items[0].untracking());
}

#[test]
fn ctrl_c_while_applying_quits_when_the_apply_fails() {
    let mut app = listing(file_rows());
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.update(ch('y'));
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::NotTracked))),
        Some(Effect::Quit)
    ));
    assert_eq!(app.working(), None, "nothing is listed again");
}

#[test]
fn cancelling_the_passphrase_while_applying_goes_back_to_the_list() {
    let mut app = listing(file_rows());
    app.update(ch('j'));
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.update(ch('y'));
    app.update(asked(Question::Passphrase { retry: false }));
    assert!(matches!(
        app.update(key(KeyCode::Esc)),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    app.update(done(Outcome::Cancelled));
    assert!(files_list(&app).items[1].adding());
}

#[test]
fn ctrl_c_while_listing_quits_when_the_list_arrives() {
    let mut app = opened();
    app.update(ch('f'));
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(done(Outcome::Files(file_rows()))),
        Some(Effect::Quit)
    ));

    let mut app = listing(file_rows());
    type_path(&mut app, ".a");
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(done(Outcome::Files(file_rows()))),
        Some(Effect::Quit)
    ));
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
fn a_plan_in_step_with_the_remote_notes_no_commits() {
    let plan = SyncPlan {
        send: vec!["~/.a".parse().unwrap()],
        divergence: Some(crate::git::Divergence {
            ahead: 0,
            behind: 0,
        }),
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("1 send · 0 receive · 0 forget".to_owned()),
            Note::Detail("send    ~/.a".to_owned()),
        ]
    );
}

#[test]
fn a_plan_without_remote_commits_says_so() {
    let mut app = asking(Question::Confirm(SyncPlan::default()));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("The remote has no commits yet.".to_owned())
        ]
    );
}

#[test]
fn a_plan_notes_its_resolved_entries_apart() {
    let plan = SyncPlan {
        divergence: Some(crate::git::Divergence {
            ahead: 0,
            behind: 0,
        }),
        ..super::report::tests::resolving_plan()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("0 send · 1 receive · 2 forget · 2 keep".to_owned()),
            Note::Detail("receive ~/.c".to_owned()),
            Note::Detail("forget  ~/.e".to_owned()),
            Note::Detail("keep    ~/.a from this Mac".to_owned()),
            Note::Detail(
                "keep    ~/.b from the remote; this Mac's file is copied to ~/.b.kumo-mine"
                    .to_owned()
            ),
            Note::Detail("forget  ~/.d, as on the remote".to_owned()),
            Note::Hint("Forgotten entries are no longer synced; their files stay."),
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

/// A conflict at `~/.zshrc` whose versions are `mine` and `theirs`.
fn conflict(kind: ConflictKind, mine: &[u8], theirs: &[u8]) -> Question {
    let version = |bytes: &[u8]| crate::sync::Version {
        entry: crate::data::entry::Entry {
            path: "~/.zshrc".parse().unwrap(),
            permissions: "0600".parse().unwrap(),
            encryption: crate::data::entry::Encryption::File,
        },
        bytes: bytes.to_vec(),
    };
    Question::Resolve(crate::sync::Conflict {
        kind,
        mine: Some(version(mine)),
        theirs: Some(version(theirs)),
    })
}

#[test]
fn a_conflict_is_noted_with_its_diff_then_asked() {
    let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
    let notes = app.take_notes();
    assert_eq!(
        notes[..2],
        [
            Note::Heading("Sync"),
            Note::Info(
                "~/.zshrc changed on this Mac and on the remote since the last sync.".to_owned()
            )
        ]
    );
    let Note::Diff(lines) = &notes[2] else {
        panic!("{notes:?}");
    };
    assert!(
        lines
            .iter()
            .any(|l| l.kind == DiffKind::Removed && l.text == "a")
    );
    assert!(
        lines
            .iter()
            .any(|l| l.kind == DiffKind::Added && l.text == "b")
    );
    assert!(matches!(
        app.screen(),
        Screen::Ask(Ask::Resolve { path }) if path.as_str() == "~/.zshrc"
    ));

    let Question::Resolve(both) = conflict(ConflictKind::Repository, b"a\n", b"b\n") else {
        unreachable!()
    };
    let cases = [
        (
            crate::sync::Conflict {
                mine: None,
                ..both.clone()
            },
            "~/.zshrc changed on the remote but is no longer synced on this Mac.",
        ),
        (
            crate::sync::Conflict {
                theirs: None,
                ..both
            },
            "~/.zshrc changed on this Mac but is no longer synced on the remote.",
        ),
    ];
    for (one_removed, info) in cases {
        let mut app = asking(Question::Resolve(one_removed));
        assert_eq!(app.take_notes()[1], Note::Info(info.to_owned()));
    }
}

#[test]
fn m_keeps_this_mac_and_r_keeps_the_remote() {
    for (letter, choice, kept) in [
        ('m', Choice::Mine, "this Mac"),
        ('r', Choice::Theirs, "the remote"),
    ] {
        let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
        app.take_notes();
        assert!(app.update(key(KeyCode::Enter)).is_none());
        match app.update(ch(letter)) {
            Some(Effect::Answer(Answer::Resolve(Some(answer)))) => assert_eq!(answer, choice),
            other => panic!("{other:?}"),
        }
        assert_eq!(app.take_notes(), [Note::entered("Keep", kept)]);
    }
}

#[test]
fn esc_or_ctrl_c_cancels_a_conflict_question() {
    let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
    app.take_notes();
    assert!(matches!(
        app.update(key(KeyCode::Esc)),
        Some(Effect::Answer(Answer::Resolve(None)))
    ));
    assert_eq!(app.take_notes(), []);

    let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
    assert!(matches!(
        app.update(ctrl('c')),
        Some(Effect::Answer(Answer::Resolve(None)))
    ));
    assert!(matches!(
        app.update(asked(conflict(ConflictKind::Home, b"a\n", b"b\n"))),
        Some(Effect::Answer(Answer::Resolve(None)))
    ));
}

#[test]
fn an_undone_merge_is_noted_when_opening() {
    let mut app = App::new("Mac".to_owned());
    app.start();
    app.take_notes();
    app.update(done(Outcome::Opened { merge_undone: true }));
    assert_eq!(
        app.take_notes(),
        [Note::Info(
            "An unfinished merge from an earlier sync was undone.".to_owned()
        )]
    );
}

#[test]
fn the_machine_name_suggestion_drops_local() {
    assert_eq!(suggested_machine_name("Work-Mac.local"), "Work-Mac");
    assert_eq!(suggested_machine_name("plain"), "plain");
    assert_eq!(suggested_machine_name(""), "");
    assert_eq!(suggested_machine_name(&"a".repeat(65)), "");
}

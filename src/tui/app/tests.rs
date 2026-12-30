use secrecy::ExposeSecret;

use super::*;
use crate::data::entry::Encryption;
use crate::ops::files::{Group, Refusal};
use crate::sync::{ConflictKind, SyncOutcome, SyncPlan};
use crate::tui::input::{MAX_TEXT_CHARS, SECRET_BYTES};
use crate::tui::testing::{
    self, addable, alt, ch, ctrl, file_row, file_rows, key, listing, paste, tracked_id,
};
use crate::tui::theme;
use crate::tui::wording::{CONVERT_QUESTION, REMOVE_QUESTION, THEMES};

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
    Event::from(FromWorker::Ask(question))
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
    let mut app = testing::app("Mac");
    assert!(matches!(app.start(), Effect::Run(Job::Open)));
    assert!(matches!(app.screen(), Screen::Busy(_)));
}

/// Keeps the theme the first-run theme picker starts on, leaving the app on the first-run form
/// with no notes left.
fn picked_theme(app: &mut App) {
    app.update(done(Outcome::NoDataRepo));
    assert!(matches!(app.screen(), Screen::FirstRunTheme(_)));
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(app.screen(), Screen::FirstRun(_)));
    app.take_notes();
}

#[test]
fn a_missing_data_repository_asks_for_the_theme_then_the_remote() {
    let mut app = testing::app("Mac");
    app.start();
    app.take_notes();
    app.update(done(Outcome::NoDataRepo));
    assert!(matches!(
        app.screen(),
        Screen::FirstRunTheme(theme::DEFAULT)
    ));
    assert_eq!(app.take_notes(), [Note::Heading("Set up kumo on this Mac")]);
    app.update(key(KeyCode::Enter));
    let Screen::FirstRun(form) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(form.machine_name.text(), "Mac");
    assert_eq!(form.focus, FirstRunField::Url);
    let notes = app.take_notes();
    assert_eq!(
        notes[0],
        Note::entered("Theme", theme_label(theme::DEFAULT))
    );
    assert!(matches!(notes[..], [_, Note::Info(_)]), "{notes:?}");
}

#[test]
fn the_first_run_starts_with_a_theme_that_applies_at_once() {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::NoDataRepo));
    app.take_notes();
    let cursor = |app: &App| match app.screen() {
        Screen::FirstRunTheme(cursor) => *cursor,
        other => panic!("{other:?}"),
    };
    assert_eq!(cursor(&app), theme::DEFAULT);
    assert!(app.update(key(KeyCode::Down)).is_none());
    assert_eq!(cursor(&app), *THEMES.last().unwrap());
    assert!(app.update(key(KeyCode::Up)).is_none());
    assert_eq!(cursor(&app), Appearance::Light);
    assert_eq!(app.appearance(), Appearance::Light);
    app.update(ch('k'));
    app.update(ch('k'));
    assert_eq!(cursor(&app), Appearance::Dark);
    assert_eq!(app.appearance(), Appearance::Dark);
    app.update(ch('j'));
    assert_eq!(app.appearance(), Appearance::Light);
    app.update(ch('x'));
    assert_eq!(cursor(&app), Appearance::Light);
    assert_eq!(app.take_notes(), Vec::<Note>::new());

    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(app.screen(), Screen::FirstRun(_)));
    assert_eq!(app.take_notes()[0], Note::entered("Theme", "Light"));
    typed(&mut app, "/tmp/remote.git");
    app.update(key(KeyCode::Enter));
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::FirstRun { theme, .. })) => assert_eq!(theme, Appearance::Light),
        other => panic!("{other:?}"),
    }
}

#[test]
fn esc_on_the_first_run_theme_quits() {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::NoDataRepo));
    assert!(matches!(app.update(key(KeyCode::Esc)), Some(Effect::Quit)));
}

#[test]
fn the_first_run_needs_a_url_and_a_valid_name() {
    let mut app = testing::app("");
    app.start();
    picked_theme(&mut app);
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
        Some(Effect::Run(Job::FirstRun {
            url,
            machine_name,
            theme,
        })) => {
            assert_eq!(url, "/tmp/remote.git");
            assert_eq!(machine_name.as_str(), "Work Mac");
            assert_eq!(theme, theme::DEFAULT);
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
fn a_refused_push_gets_a_hint_for_the_first_run_or_a_sync() {
    let refused = || {
        Outcome::Failed(Error::PushRefused {
            reason: "pre-receive hook declined".to_owned(),
            stderr: String::new(),
        })
    };
    let mut app = submitted_first_run("/tmp/remote.git");
    app.take_notes();
    app.update(done(refused()));
    assert!(matches!(app.screen(), Screen::FirstRun(_)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Failed("the remote refused the push (pre-receive hook declined)".to_owned()),
            Note::Hint(
                "Nothing was changed. Check why the remote refuses pushes, such as its hooks or \
                 branch protection, then try again."
            ),
        ]
    );

    let mut app = opened();
    app.update(ch('s'));
    app.take_notes();
    app.update(done(refused()));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Hint(
            "Check why the remote refuses pushes, such as its hooks or branch protection. The \
             changes stay committed on this Mac; sync again once the remote accepts pushes."
        ))
    );
}

#[test]
fn a_sync_that_fails_after_backing_up_names_the_backups() {
    let mut app = opened();
    app.update(ch('s'));
    app.take_notes();
    let failure = crate::sync::SyncFailure {
        error: Error::PushRejected,
        backups: Some(crate::sync::BackupReport {
            folder: "20231114T221320Z".to_owned(),
            count: 2,
        }),
    };
    app.update(done(Outcome::SyncFailed(Box::new(failure))));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Failed("the remote has new changes; sync again".to_owned()),
            Note::Detail("Backed up 2 files to ~/.kumo/backups/20231114T221320Z".to_owned()),
        ]
    );
}

/// A new app offering `Mac` after the theme is picked, `url` typed and the form submitted, with
/// the notes left.
fn submitted_first_run(url: &str) -> App {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    typed(&mut app, url);
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::FirstRun { .. }))
    ));
    app
}

/// The first-run form on the screen of `app`.
fn first_run_form(app: &App) -> &FirstRunForm {
    match app.screen() {
        Screen::FirstRun(form) => form,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_paste_goes_into_the_focused_first_run_field() {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    assert!(app.update(paste("/tmp/remote.git")).is_none());
    assert_eq!(first_run_form(&app).url.text(), "/tmp/remote.git");
    assert_eq!(first_run_form(&app).machine_name.text(), "Mac");
    app.update(key(KeyCode::Tab));
    assert!(app.update(paste(" Pro")).is_none());
    assert_eq!(first_run_form(&app).machine_name.text(), "Mac Pro");
    assert_eq!(first_run_form(&app).url.text(), "/tmp/remote.git");
    assert_eq!(app.take_notes(), []);
}

#[test]
fn a_paste_cut_at_the_limit_of_a_field_is_noted_without_its_text() {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    let long = "x".repeat(MAX_TEXT_CHARS + 1);
    assert!(app.update(paste(&long)).is_none());
    assert_eq!(
        first_run_form(&app).url.text().chars().count(),
        MAX_TEXT_CHARS
    );
    assert_eq!(app.take_notes(), [Note::Warning(text_paste_cut())]);
    assert_eq!(
        text_paste_cut(),
        "Only part of the paste was kept: a field holds up to 1024 characters."
    );
}

#[test]
fn esc_on_the_first_run_form_clears_the_field_then_quits() {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    typed(&mut app, "/tmp/remote.git");
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert_eq!(first_run_form(&app).url.text(), "");
    assert_eq!(first_run_form(&app).machine_name.text(), "Mac");
    typed(&mut app, "/tmp/remote.git");
    app.update(key(KeyCode::Tab));
    assert!(app.update(key(KeyCode::Esc)).is_none());
    let form = first_run_form(&app);
    assert_eq!(form.machine_name.text(), "");
    assert_eq!(form.url.text(), "/tmp/remote.git");
    assert_eq!(form.focus, FirstRunField::MachineName);
    assert!(matches!(app.update(key(KeyCode::Esc)), Some(Effect::Quit)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn esc_on_an_untouched_first_run_form_quits() {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    assert!(matches!(app.update(key(KeyCode::Esc)), Some(Effect::Quit)));
}

/// An app asking for the machine name, prefilled with `Mac`.
fn naming() -> App {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    app
}

/// The machine name being typed on the screen of `app`.
fn name_input(app: &App) -> &TextInput {
    match app.screen() {
        Screen::NameMachine(input) | Screen::Rename(input) => input,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_paste_goes_into_the_machine_name() {
    let mut app = naming();
    app.update(key(KeyCode::Home));
    assert!(app.update(paste("Work\n")).is_none());
    assert_eq!(name_input(&app).text(), "WorkMac");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::NameMachine(name))) => assert_eq!(name.as_str(), "WorkMac"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn esc_on_the_name_screen_clears_the_name_then_quits() {
    let mut app = naming();
    app.take_notes();
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert_eq!(name_input(&app).text(), "");
    assert!(matches!(app.update(key(KeyCode::Esc)), Some(Effect::Quit)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn a_missing_machine_name_is_asked_again() {
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    assert!(matches!(app.screen(), Screen::NameMachine { .. }));
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::NameMachine(name))) => assert_eq!(name.as_str(), "Mac"),
        other => panic!("{other:?}"),
    }
    app.update(done(Outcome::Failed(Error::OperationInProgress("merge"))));
    assert!(matches!(app.screen(), Screen::Stopped { update: false }));
}

#[test]
fn the_remote_url_is_noted_without_credentials() {
    let mut app = submitted_first_run("https://me:to/ken@example.com/me/\u{202e}dots.git");
    assert_eq!(
        app.take_notes()[0],
        Note::entered("Remote URL", "https://***@example.com/me/?dots.git")
    );
}

#[test]
fn a_url_with_credentials_is_cleared_for_the_user_to_enter_again() {
    let mut app = submitted_first_run("https://me:token@example.com/me/dots.git");
    app.take_notes();
    app.update(done(Outcome::Failed(Error::CredentialsInUrl)));
    let form = first_run_form(&app);
    assert_eq!(form.url.text(), "");
    assert_eq!(form.focus, FirstRunField::Url);
    assert_eq!(form.machine_name.text(), "Mac");
    assert!(app.take_notes().contains(&Note::Failed(
        "the remote URL holds a user name or token".to_owned()
    )));
}

/// An app in the first run from `/tmp/remote.git`, asked whether to remove two files, with no
/// notes left.
fn asked_to_remove() -> App {
    let mut app = submitted_first_run("/tmp/remote.git");
    app.take_notes();
    let files = vec!["LICENSE".to_owned(), "README.md".to_owned()];
    assert!(app.update(asked(Question::RemoveFiles(files))).is_none());
    assert_eq!(
        app.take_notes(),
        [
            Note::Info("The remote has no kumo data, only these files:".to_owned()),
            Note::Detail("LICENSE".to_owned()),
            Note::Detail("README.md".to_owned()),
            Note::Info(
                "kumo removes them in a new commit. They stay in the git history.".to_owned()
            ),
        ]
    );
    app
}

#[test]
fn only_y_agrees_to_remove_the_files_of_the_remote() {
    let mut app = asked_to_remove();
    for code in [KeyCode::Enter, KeyCode::Char('x'), KeyCode::Char(' ')] {
        assert!(app.update(key(code)).is_none());
        assert!(matches!(app.screen(), Screen::Ask(Ask::RemoveFiles)));
    }
    assert_eq!(app.take_notes(), []);
    assert!(matches!(
        app.update(ch('y')),
        Some(Effect::Answer(Answer::RemoveFiles(true)))
    ));
    assert_eq!(app.take_notes(), [Note::entered(REMOVE_QUESTION, "yes")]);
    assert!(matches!(
        app.screen(),
        Screen::Busy("Setting up the remote…")
    ));
    app.update(done(Outcome::Opened {
        merge_undone: false,
    }));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
}

#[test]
fn declining_to_remove_the_files_returns_to_the_form_as_it_was() {
    for code in [KeyCode::Esc, KeyCode::Char('n')] {
        let mut app = asked_to_remove();
        assert!(matches!(
            app.update(key(code)),
            Some(Effect::Answer(Answer::RemoveFiles(false)))
        ));
        assert!(app.update(done(Outcome::Cancelled)).is_none());
        assert_eq!(first_run_form(&app).url.text(), "/tmp/remote.git");
        assert_eq!(first_run_form(&app).machine_name.text(), "Mac");
        assert_eq!(
            app.take_notes(),
            [
                Note::entered(REMOVE_QUESTION, "no"),
                Note::Info(report::CANCELLED.to_owned())
            ]
        );
        // The machine name still has the focus, so Enter submits the form again.
        assert!(matches!(
            app.update(key(KeyCode::Enter)),
            Some(Effect::Run(Job::FirstRun { url, .. })) if url == "/tmp/remote.git"
        ));
    }
}

#[test]
fn the_question_about_the_files_is_declined_while_kumo_quits() {
    let mut app = submitted_first_run("/tmp/remote.git");
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(asked(Question::RemoveFiles(vec!["README".to_owned()]))),
        Some(Effect::Answer(Answer::RemoveFiles(false)))
    ));
}

#[test]
fn ctrl_c_on_the_question_about_the_files_declines_and_quits() {
    let mut app = asked_to_remove();
    assert!(matches!(
        app.update(ctrl('c')),
        Some(Effect::Answer(Answer::RemoveFiles(false)))
    ));
    assert!(matches!(
        app.update(done(Outcome::Cancelled)),
        Some(Effect::Quit)
    ));
}

#[test]
fn an_unknown_visibility_is_a_warning_during_the_first_run() {
    let mut app = submitted_first_run("git@work:me/dots.git");
    app.take_notes();
    assert!(
        app.update(Event::from(FromWorker::VisibilityUnknown))
            .is_none()
    );
    assert!(matches!(app.screen(), Screen::Busy(_)));
    assert_eq!(
        app.take_notes(),
        [Note::Warning(
            "kumo could not check whether the remote is private. Make sure that it is.".to_owned()
        )]
    );
    app.update(done(Outcome::Opened {
        merge_undone: false,
    }));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
}

#[test]
fn a_remote_that_cannot_be_used_keeps_the_form_and_gets_a_hint() {
    for (error, focus, message, hint) in [
        (
            Error::PublicRemote,
            FirstRunField::MachineName,
            "the remote repository can be read without signing in",
            "File paths, variable names, Mac names and commit emails in it are not encrypted. \
             Make it private, then try again.",
        ),
        (
            Error::NotADataRepo,
            FirstRunField::Url,
            "the repository is not a kumo data repository; use an empty repository",
            "Use a repository with no commits, or a new one with one branch, no tags and only \
             README.md, LICENSE or .gitignore in its history.",
        ),
    ] {
        let mut app = submitted_first_run("/tmp/remote.git");
        app.take_notes();
        app.update(done(Outcome::Failed(error)));
        assert_eq!(first_run_form(&app).url.text(), "/tmp/remote.git");
        assert_eq!(first_run_form(&app).focus, focus);
        assert_eq!(
            app.take_notes(),
            [Note::Failed(message.to_owned()), Note::Hint(hint)]
        );
    }
    assert_eq!(Report::from_error(&Error::NotADataRepo).hint, None);
}

#[test]
fn a_failed_open_stops_until_r() {
    let mut app = testing::app("Mac");
    app.start();
    app.take_notes();
    let locked = Error::Locked {
        path: "/h/.kumo/lock".into(),
    };
    app.update(done(Outcome::Failed(locked)));
    assert!(matches!(app.screen(), Screen::Stopped { update: false }));
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Open ~/.kumo"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
    assert!(matches!(notes.last(), Some(Note::Hint(_))), "{notes:?}");
    assert!(app.update(ch('x')).is_none());
    assert!(app.update(ch('u')).is_none());
    assert!(matches!(app.update(ch('r')), Some(Effect::Run(Job::Open))));
}

#[test]
fn a_corrupt_manifest_gets_another_hint_on_opening_than_in_a_sync() {
    let error = || Error::InvalidManifest("format is missing");
    let on_opening = Report::from_open_error(&error()).hint.unwrap();
    let in_a_sync = Report::from_error(&error()).hint.unwrap();
    assert_ne!(on_opening, in_a_sync);

    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(error())));
    assert_eq!(app.take_notes().last(), Some(&Note::Hint(on_opening)));

    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    app.update(key(KeyCode::Enter));
    app.update(done(Outcome::Failed(error())));
    assert!(matches!(app.screen(), Screen::Stopped { update: false }));
    assert_eq!(app.take_notes().last(), Some(&Note::Hint(on_opening)));

    let mut app = opened();
    app.update(ch('s'));
    app.update(done(Outcome::Failed(error())));
    assert_eq!(app.take_notes().last(), Some(&Note::Hint(in_a_sync)));
}

#[test]
fn the_menu_moves_and_chooses() {
    let mut app = opened();
    app.update(key(KeyCode::Left));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Quit)));
    app.update(key(KeyCode::Left));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Update)));
    app.update(key(KeyCode::Left));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Settings)));
    app.update(key(KeyCode::Right));
    app.update(key(KeyCode::Right));
    app.update(key(KeyCode::Right));
    app.update(key(KeyCode::Right));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::ListFiles(typed_paths))) if typed_paths.is_empty()
    ));
    app.update(done(Outcome::Files(file_rows())));
    assert!(matches!(app.screen(), Screen::Files(_)));
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);
    assert!(matches!(app.update(ch('q')), Some(Effect::Quit)));
}

#[test]
fn letters_with_option_or_ctrl_choose_nothing() {
    for with_modifier in [alt, ctrl] {
        let mut app = opened();
        for c in ['s', 'f', 'o', 'u', 'q', 'l'] {
            assert!(app.update(with_modifier(c)).is_none(), "{c}");
            assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)), "{c}");
        }
        app.update(Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT)));
        assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));

        let mut app = asking(Question::Confirm(SyncPlan::default()));
        assert!(app.update(with_modifier('y')).is_none());
        assert!(matches!(app.screen(), Screen::Ask(Ask::Confirm)));

        let mut app = listing(file_rows());
        app.update(with_modifier('G'));
        app.update(with_modifier(' '));
        assert_eq!(files_list(&app).cursor(), 0);
        assert!(!files_list(&app).any_marked());
    }
}

#[test]
fn enter_with_option_or_ctrl_agrees_to_nothing() {
    for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
        let enter = || Event::Key(KeyEvent::new(KeyCode::Enter, modifiers));

        let mut app = opened();
        assert!(app.update(enter()).is_none());
        assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));

        let mut app = asking(Question::Confirm(SyncPlan::default()));
        assert!(app.update(enter()).is_none());
        assert!(matches!(app.screen(), Screen::Ask(Ask::Confirm)));

        let mut app = asking(Question::Passphrase { retry: false });
        typed(&mut app, "p");
        assert!(app.update(enter()).is_none());
        assert!(matches!(
            app.screen(),
            Screen::Ask(Ask::Passphrase { input }) if !input.is_empty()
        ));

        let mut app = listing(file_rows());
        pressed(&mut app, [ch(' '), enter()]);
        assert!(matches!(app.screen(), Screen::Files(_)));
        pressed(&mut app, [key(KeyCode::Enter), enter()]);
        assert!(matches!(app.screen(), Screen::ConfirmFiles(_)));

        let mut app = testing::listing_tracked_env(Encryption::File);
        choose_to_convert(&mut app, [ch('j'), ch('j')]);
        let inspection = testing::env_inspection(Encryption::File);
        pressed(&mut app, [done(Outcome::Inspected(inspection)), enter()]);
        assert!(matches!(app.screen(), Screen::ConfirmConvert(..)));
    }
}

#[test]
fn ctrl_u_clears_the_field_being_typed_in() {
    let mut app = testing::app("Mac");
    app.start();
    picked_theme(&mut app);
    typed(&mut app, "/tmp/remote.git");
    app.update(ctrl('u'));
    assert!(first_run_form(&app).url.is_empty());

    let mut app = naming();
    typed(&mut app, "Mac");
    app.update(ctrl('u'));
    assert!(name_input(&app).is_empty());

    let mut app = in_settings();
    app.update(key(KeyCode::Enter));
    assert!(!name_input(&app).is_empty());
    app.update(ctrl('u'));
    assert!(name_input(&app).is_empty());

    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    app.update(ctrl('u'));
    assert!(files_list(&app).path_field().unwrap().is_empty());

    for question in [
        Question::Passphrase { retry: false },
        Question::NewPassphrase,
    ] {
        let mut app = asking(question);
        typed(&mut app, "ab");
        app.update(ctrl('u'));
        let Screen::Ask(Ask::Passphrase { input } | Ask::NewPassphrase { first: input, .. }) =
            app.screen()
        else {
            panic!("{:?}", app.screen());
        };
        assert!(input.is_empty());
    }
}

fn files_list(app: &App) -> &FileList {
    match app.screen() {
        Screen::Files(list) | Screen::ConfirmFiles(list) => list,
        other => panic!("{other:?}"),
    }
}

/// The value picker of the tracked file being read to change its encryption.
fn choosing(app: &App) -> &ValuePicker {
    match app.screen() {
        Screen::ChooseValues(converting) => match converting.list.panel() {
            Some(Panel::Values(picker)) => picker,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

/// Chooses Not encrypted in the encryption menu of the file under the cursor.
fn choose_not_encrypted(app: &mut App) {
    for event in [ch('e'), ch('j'), ch('j'), key(KeyCode::Enter)] {
        assert!(app.update(event).is_none());
    }
    assert!(files_list(app).panel().is_none());
}

#[test]
fn marked_files_are_summed_up_warned_about_and_applied_in_one_job() {
    let mut app = listing(file_rows());
    assert!(app.update(key(KeyCode::Enter)).is_none(), "nothing marked");
    assert!(matches!(app.screen(), Screen::Files(_)));
    app.update(ch(' '));
    app.update(ch('j'));
    app.update(ch(' '));
    choose_not_encrypted(&mut app);
    app.update(ch('j'));
    app.update(ch(' '));
    assert!(!files_list(&app).items()[2].marked, "a missing file");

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
    assert_eq!(
        files_list(&app).items()[1].encryption,
        Encryption::None,
        "the marks stay"
    );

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
        added: vec![crate::ops::files::AddedFile {
            id: "000000000002".parse().unwrap(),
            path: "~/.gitconfig".parse().unwrap(),
        }],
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

/// `~/.env` of [`testing::env_file`], marked.
fn listing_env() -> App {
    let mut app = listing(vec![file_row(".env", Group::Other, testing::env_file())]);
    app.update(ch(' '));
    app
}

#[test]
fn values_are_chosen_in_the_picker_and_noted_before_applying() {
    let mut app = listing_env();
    app.update(ch('e'));
    assert!(matches!(
        files_list(&app).panel(),
        Some(Panel::Encryption(EncryptionChoice::File))
    ));
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Enter));
    assert!(matches!(files_list(&app).panel(), Some(Panel::Values(_))));
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Down));
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    assert!(files_list(&app).panel().is_none());
    assert_eq!(app.take_notes(), []);

    app.update(key(KeyCode::Enter));
    assert!(matches!(app.screen(), Screen::ConfirmFiles(_)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Info("1 add".to_owned()),
            Note::Detail("add           ~/.env, 1 value encrypted: API_TOKEN".to_owned()),
            Note::Warning(
                "~/.env: the values of DB_URL look secret but stay not encrypted.".to_owned()
            ),
            Note::Hint(VALUES_HINT),
        ]
    );
    let changes = match app.update(ch('y')) {
        Some(Effect::Run(Job::ApplyFiles(changes))) => changes,
        other => panic!("{other:?}"),
    };
    let Encryption::Values(secrets) = &changes.add[0].encryption else {
        panic!("{changes:?}");
    };
    assert_eq!(secrets.identifiers(), ["API_TOKEN"]);
}

const VALUES_HINT: &str =
    "To choose more values or encrypt the whole file, answer n and press e on it.";

#[test]
fn a_private_key_left_by_values_is_warned_about_with_each_hint() {
    let key_env = testing::private_key_dotenv(&[
        ("A_TOKEN", true, false),
        ("B_TOKEN", true, false),
        ("C", false, false),
    ]);
    let mut app = listing(vec![
        file_row(".gitconfig", Group::Git, addable(&["token"])),
        file_row(".env", Group::Other, key_env),
    ]);
    app.update(ch(' '));
    choose_not_encrypted(&mut app);
    app.update(ch('j'));
    app.update(ch(' '));
    for event in [ch('e'), ch('j'), key(KeyCode::Enter)] {
        app.update(event);
    }
    for event in [
        ch(' '),
        ch('j'),
        ch(' '),
        ch('j'),
        ch(' '),
        key(KeyCode::Enter),
    ] {
        app.update(event);
    }
    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_notes()[4..],
        [
            Note::Warning(
                "~/.gitconfig is not encrypted and has names that look like secrets: token."
                    .to_owned()
            ),
            Note::Warning(
                "~/.env holds a private key, which values encryption leaves not encrypted."
                    .to_owned()
            ),
            Note::Warning(
                "~/.env: the values of A_TOKEN, B_TOKEN look secret but stay not encrypted."
                    .to_owned()
            ),
            Note::Hint("To encrypt a file, answer n and press e on it."),
            Note::Hint(VALUES_HINT),
        ]
    );
}

#[test]
fn values_with_every_suggested_name_are_noted_without_a_warning() {
    let names = ["A_KEY", "B_TOKEN", "C_SECRET", "D_PASSWORD"];
    let variables: Vec<(&str, bool, bool)> = names.iter().map(|n| (*n, true, false)).collect();
    let mut app = listing(vec![file_row(
        ".env",
        Group::Other,
        testing::dotenv(&variables),
    )]);
    app.update(ch(' '));
    for event in [ch('e'), ch('j'), key(KeyCode::Enter), key(KeyCode::Enter)] {
        app.update(event);
    }
    app.update(key(KeyCode::Enter));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Info("1 add".to_owned()),
            Note::Detail(
                "add           ~/.env, 4 values encrypted: A_KEY, B_TOKEN, C_SECRET and 1 more"
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn esc_goes_back_from_the_picker_to_the_menu_to_the_list_keeping_the_encryption() {
    let mut app = listing_env();
    app.update(ch('e'));
    app.update(ch('j'));
    app.update(ch('j'));
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Files(_)), "the list stays");
    assert!(files_list(&app).panel().is_none());
    assert_eq!(files_list(&app).items()[0].encryption, Encryption::File);

    app.update(ch('e'));
    app.update(ch('j'));
    app.update(key(KeyCode::Enter));
    app.update(ch(' '));
    app.update(key(KeyCode::Esc));
    assert!(matches!(
        files_list(&app).panel(),
        Some(Panel::Encryption(EncryptionChoice::Values))
    ));
    app.update(key(KeyCode::Esc));
    assert!(files_list(&app).panel().is_none());
    assert_eq!(files_list(&app).items()[0].encryption, Encryption::File);
    assert_eq!(app.take_notes(), []);
}

#[test]
fn e_does_nothing_on_a_file_that_is_neither_tracked_nor_marked_to_be_added() {
    let mut app = listing(file_rows());
    for at in 1..3 {
        app.update(ch('j'));
        app.update(ch('e'));
        assert!(files_list(&app).panel().is_none(), "{at}");
    }
    app.update(ch('g'));
    app.update(ch(' '));
    app.update(ch('e'));
    assert!(
        files_list(&app).panel().is_none(),
        "marked to stop tracking"
    );
    assert_eq!(app.take_notes(), []);
}

/// [`listing_env`] with `~/.env` marked to add with the values encryption the picker suggests.
fn listing_env_with_values() -> App {
    let mut app = listing_env();
    for event in [ch('e'), ch('j'), key(KeyCode::Enter), key(KeyCode::Enter)] {
        app.update(event);
    }
    assert!(matches!(
        files_list(&app).items()[0].encryption,
        Encryption::Values(_)
    ));
    app
}

/// [`listing_env_with_values`] read again after `~/.a` is typed, with `~/.env` now `env`, and
/// without the notes before the list is read again.
fn reread_with_env(env: FileState) -> App {
    let mut app = listing_env_with_values();
    type_path(&mut app, ".a");
    app.take_notes();
    app.update(done(Outcome::Files(vec![
        file_row(".a", Group::Other, addable(&[])),
        file_row(".env", Group::Other, env),
    ])));
    app
}

#[test]
fn values_whose_file_changed_are_replaced_with_file_encryption_and_noted() {
    let changed = testing::dotenv(&[("API_TOKEN", true, true), ("DB_URL", true, false)]);
    let mut app = reread_with_env(changed);
    assert_eq!(files_list(&app).items()[1].encryption, Encryption::File);
    assert_eq!(
        app.take_notes(),
        [
            Note::Info(
                "~/.env changed, so it will be added with the whole file encrypted. Press e to \
                 choose values again."
                    .to_owned()
            ),
            Note::Info("Marked ~/.a to add.".to_owned()),
        ]
    );
}

#[test]
fn values_that_now_end_with_a_backslash_are_replaced_with_file_encryption() {
    let changed = crate::ops::files::Scan::of(b"API_TOKEN=x\\\nDB_URL=y\n");
    let app = reread_with_env(FileState::Addable(changed));
    assert_eq!(files_list(&app).items()[1].encryption, Encryption::File);
}

#[test]
fn values_whose_file_can_no_longer_offer_any_are_replaced_saying_why() {
    let not_dotenv = FileState::Addable(crate::ops::files::Scan::of(b"A=1\nnot dotenv\n"));
    let mut app = reread_with_env(not_dotenv);
    assert_eq!(files_list(&app).items()[1].encryption, Encryption::File);
    assert_eq!(
        app.take_notes()[0],
        Note::Info(
            "~/.env changed, so it will be added with the whole file encrypted. Line 2 of ~/.env \
             is not NAME=value, so its values cannot be encrypted."
                .to_owned()
        )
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
    assert!(files_list(&app).items()[0].marked);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::Info(report::CANCELLED.to_owned())]);
}

#[test]
fn a_typed_path_is_looked_up_then_marked() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    assert!(files_list(&app).on_add_path());
    app.update(key(KeyCode::Enter));
    assert!(files_list(&app).path_field().is_some());
    typed(&mut app, ".kumo/x");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Files"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
    assert!(
        files_list(&app).path_field().is_some(),
        "a refused path keeps asking"
    );

    for _ in 0..".kumo/x".len() {
        app.update(key(KeyCode::Backspace));
    }
    typed(&mut app, ".a");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::ListFiles(typed_paths))) => {
            assert_eq!(typed_paths, ["~/.a".parse::<HomePath>().unwrap()]);
        }
        other => panic!("{other:?}"),
    }
    assert!(app.update(ch('j')).is_none(), "keys wait for the lookup");
    let mut rows = file_rows();
    rows.push(file_row(".a", Group::Other, addable(&[])));
    assert_eq!(app.running_label(), Some("Reading your files…"));
    app.update(done(Outcome::Files(rows)));
    let list = files_list(&app);
    assert_eq!(list.cursor(), 3);
    assert!(list.items()[3].adding());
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
    assert_eq!(files_list(&app).cursor(), 0);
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
    assert_eq!(files_list(&app).typed_paths(), Vec::<HomePath>::new());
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

/// Types `rel` into the path field of `app` and submits it.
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
    assert_eq!(list.typed_paths(), Vec::<HomePath>::new());
    assert_eq!(list.items().len(), 3);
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
            FileState::Refused(Refusal::NotAFile),
            "~/.x is not a regular file.",
        ),
        (
            FileState::Refused(Refusal::TooLarge {
                limit: 10 * 1024 * 1024,
            }),
            "~/.x is larger than 10 MiB.",
        ),
        (
            FileState::Refused(Refusal::InRoot),
            "~/.x points into ~/.kumo.",
        ),
        (
            FileState::Refused(Refusal::Other("denied".to_owned())),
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
        assert_eq!(files_list(&app).typed_paths(), Vec::<HomePath>::new());
    }
}

#[test]
fn esc_closes_the_path_field_then_leaves_the_list() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Esc));
    assert!(files_list(&app).path_field().is_none());
    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn a_whole_path_pasted_replaces_a_path_field_that_holds_only_the_home_prefix() {
    for (typed_before, pasted, field) in [
        ("", "~/.a\n", "~/.a"),
        ("", "\n\t~/.a", "~/.a"),
        ("", "/x/.a", "/x/.a"),
        ("", "~x", "~/~x"),
        ("dir", "/.a", "~/dir/.a"),
    ] {
        let mut app = listing(file_rows());
        app.update(ch('G'));
        app.update(key(KeyCode::Enter));
        typed(&mut app, typed_before);
        app.update(paste(pasted));
        assert_eq!(files_list(&app).path_field().unwrap().text(), field);
        assert_eq!(app.take_notes(), []);
    }
}

#[test]
fn a_paste_goes_into_the_path_field_only_while_it_is_open() {
    let mut app = listing(file_rows());
    app.update(paste(" "));
    let list = files_list(&app);
    assert!(list.path_field().is_none());
    assert!(!list.any_marked());
    assert_eq!(list.cursor(), 0);

    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    assert!(app.update(paste(".a\n")).is_none());
    assert_eq!(files_list(&app).path_field().unwrap().text(), "~/.a");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::ListFiles(typed_paths))) => {
            assert_eq!(typed_paths, ["~/.a".parse::<HomePath>().unwrap()]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_paste_is_ignored_by_the_path_field_while_a_job_runs() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    app.task = Some(Task::ReadFiles(Reread::AfterFailure { esc_pressed: false }));
    assert!(app.update(paste(".a")).is_none());
    assert_eq!(files_list(&app).path_field().unwrap().text(), "~/");
    assert_eq!(app.take_notes(), []);
}

#[test]
fn a_paste_cut_in_the_path_field_is_noted_under_the_files_heading() {
    let mut app = listing(file_rows());
    app.update(ch('G'));
    app.update(key(KeyCode::Enter));
    app.update(paste(&"x".repeat(MAX_TEXT_CHARS)));
    assert_eq!(
        app.take_notes(),
        [Note::Heading("Files"), Note::Warning(text_paste_cut())]
    );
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
        Some(Effect::Run(Job::ListFiles(typed_paths))) if typed_paths.is_empty()
    ));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(matches!(app.take_notes()[0], Note::Failed(_)));
    assert_eq!(app.running_label(), Some("Reading your files…"));
    app.update(done(Outcome::Files(file_rows())));
    assert!(files_list(&app).items()[0].untracking());
}

/// An app listing the files again after an apply of the first file failed, with no notes left.
fn rereading_after_a_failed_apply() -> App {
    let mut app = listing(file_rows());
    app.update(ch(' '));
    app.update(key(KeyCode::Enter));
    app.update(ch('y'));
    app.update(done(Outcome::Failed(Error::NotTracked)));
    app.take_notes();
    assert_eq!(app.running_label(), Some("Reading your files…"));
    app
}

#[test]
fn esc_while_listing_again_after_a_failure_goes_to_the_menu_once_listed() {
    let mut app = rereading_after_a_failed_apply();
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(app.update(done(Outcome::Files(file_rows()))).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(app.take_notes(), []);

    let mut app = rereading_after_a_failed_apply();
    app.update(key(KeyCode::Esc));
    app.update(key(KeyCode::Esc));
    app.update(done(Outcome::Failed(Error::NotADataRepo)));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert!(matches!(app.take_notes()[..], [Note::Failed(_), ..]));
}

#[test]
fn esc_while_listing_again_after_a_failed_read_or_change_goes_to_the_menu_once_listed() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    app.update(done(Outcome::Failed(Error::WrongPassphrase)));
    let mut changing = converting();
    changing.update(done(Outcome::Failed(Error::NothingToCommit)));
    for mut app in [app, changing] {
        assert_eq!(app.running_label(), Some("Reading your files…"));
        app.take_notes();
        assert!(app.update(key(KeyCode::Esc)).is_none());
        assert!(app.update(done(Outcome::Files(Vec::new()))).is_none());
        assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
        assert_eq!(app.take_notes(), []);
    }
}

#[test]
fn esc_then_ctrl_c_while_listing_again_after_a_failure_quits_from_the_menu() {
    let mut app = rereading_after_a_failed_apply();
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(done(Outcome::Files(file_rows()))),
        Some(Effect::Quit)
    ));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
    assert_eq!(
        app.take_notes(),
        [Note::Hint(
            "kumo quits when this step ends. Press Ctrl-C again to quit now."
        )]
    );
}

#[test]
fn other_keys_while_listing_again_after_a_failure_are_dropped() {
    let mut app = rereading_after_a_failed_apply();
    for event in [
        ch('j'),
        ch('G'),
        ch(' '),
        ch('y'),
        ch('e'),
        key(KeyCode::Enter),
    ] {
        assert!(app.update(event).is_none());
    }
    assert!(app.update(done(Outcome::Files(file_rows()))).is_none());
    let list = files_list(&app);
    assert_eq!(list.cursor(), 0);
    assert!(list.items()[0].untracking());
    assert!(list.panel().is_none());
    assert_eq!(app.running_label(), None);

    app.update(key(KeyCode::Esc));
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Files)));
}

#[test]
fn esc_while_a_typed_path_is_looked_up_is_dropped() {
    let mut app = listing(file_rows());
    type_path(&mut app, ".a");
    app.update(key(KeyCode::Esc));
    app.update(done(Outcome::Files(file_rows())));
    assert!(matches!(app.screen(), Screen::Files(_)));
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
    assert_eq!(app.running_label(), None, "nothing is listed again");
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
    assert!(files_list(&app).items()[1].adding());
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

const SYNC_FIRST_HINT: &str = "Sync first on your other Macs if they have edits to this file.";

const EARLIER_COMMITS_HINT: &str =
    "Earlier commits in the remote still hold this file as it was stored before.";

fn convert_question_entered(answer: &str) -> Note {
    Note::entered(CONVERT_QUESTION, answer)
}

/// Presses `events` on `app`, expecting no effect from any of them.
fn pressed(app: &mut App, events: impl IntoIterator<Item = Event>) {
    for event in events {
        assert!(app.update(event).is_none());
    }
}

/// Presses e on `~/.env`, then `steps` in its encryption menu, then Enter, expecting the file to
/// be read.
fn choose_to_convert(app: &mut App, steps: impl IntoIterator<Item = Event>) {
    pressed(app, [ch('e')]);
    choose_to_convert_from_menu(app, steps);
}

/// Presses `steps` in the open encryption menu of `~/.env`, then Enter, expecting the file to be
/// read.
fn choose_to_convert_from_menu(app: &mut App, steps: impl IntoIterator<Item = Event>) {
    pressed(app, steps);
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::Inspect(id))) if id == testing::env_id()
    ));
}

#[test]
fn e_on_a_tracked_file_opens_the_menu_on_its_encryption_and_the_same_choice_says_so() {
    // The step stays on the choice the menu opens on: File is at the top and None at the bottom.
    for (encryption, choice, step, already) in [
        (
            Encryption::File,
            EncryptionChoice::File,
            ch('k'),
            "~/.env is already encrypted.",
        ),
        (
            Encryption::None,
            EncryptionChoice::None,
            ch('j'),
            "~/.env is already not encrypted.",
        ),
    ] {
        let mut app = testing::listing_tracked_env(encryption.clone());
        pressed(&mut app, [ch('e')]);
        assert!(matches!(files_list(&app).panel(), Some(Panel::Encryption(c)) if *c == choice));
        choose_to_convert_from_menu(&mut app, [step]);
        pressed(
            &mut app,
            [done(Outcome::Inspected(testing::env_inspection(
                encryption,
            )))],
        );
        assert!(matches!(app.screen(), Screen::Files(_)), "nothing is asked");
        assert_eq!(
            app.take_notes(),
            [Note::Heading("Files"), Note::Info(already.to_owned())]
        );
    }

    let mut app = testing::listing_tracked_env(Encryption::None);
    pressed(&mut app, [ch('e'), ch('k')]);
    assert!(
        matches!(
            files_list(&app).panel(),
            Some(Panel::Encryption(EncryptionChoice::Values))
        ),
        "values can be chosen before the file is read"
    );
}

#[test]
fn e_on_a_tracked_file_is_refused_while_files_are_marked() {
    let mut app = listing(file_rows());
    pressed(&mut app, [ch('j'), ch(' '), ch('g'), ch('e')]);
    assert!(files_list(&app).panel().is_none());
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Info(
                "Apply or clear the marked files before changing the encryption of a tracked \
                 file."
                    .to_owned()
            ),
        ]
    );
}

#[test]
fn a_weaker_encryption_is_read_warned_about_asked_and_committed() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    assert_eq!(app.running_label(), Some("Reading the file…"));
    assert!(matches!(app.screen(), Screen::Busy("Reading the file…")));
    assert!(app.update(ch('y')).is_none(), "keys wait for the file");

    pressed(&mut app, [asked(Question::Passphrase { retry: false })]);
    typed(&mut app, "p");
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Answer(Answer::Passphrase(Some(_))))
    ));
    let inspection = testing::env_inspection(Encryption::File);
    assert!(app.update(done(Outcome::Inspected(inspection))).is_none());
    assert!(matches!(
        app.screen(),
        Screen::ConfirmConvert(c, Encryption::None) if c.inspection.id == testing::env_id()
    ));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::entered("Passphrase", "•"),
            Note::Detail("change        ~/.env, encrypted → not encrypted".to_owned()),
            Note::Warning(
                "~/.env is not encrypted and has names that look like secrets: API_TOKEN, DB_URL."
                    .to_owned()
            ),
            Note::Hint(SYNC_FIRST_HINT),
        ]
    );

    assert!(app.update(ch('x')).is_none());
    assert!(matches!(
        app.update(ch('y')),
        Some(Effect::Run(Job::Convert(id, Encryption::None))) if id == testing::env_id()
    ));
    assert_eq!(app.running_label(), Some("Changing the encryption…"));
    assert_eq!(app.take_notes(), [convert_question_entered("yes")]);

    let converted = testing::env_converted(Encryption::File, Encryption::None);
    assert!(app.update(done(Outcome::Converted(converted))).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(
        app.take_notes(),
        [
            Note::Done("Changed the encryption of ~/.env.".to_owned()),
            Note::Detail("Now not encrypted".to_owned()),
            Note::Hint("It is committed on this Mac. Sync sends it to the remote."),
        ]
    );
}

#[test]
fn values_are_chosen_after_the_file_is_read_and_n_goes_back_to_the_list() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j')]);
    let inspection = testing::env_inspection(Encryption::File);
    assert!(app.update(done(Outcome::Inspected(inspection))).is_none());
    assert_eq!(
        choosing(&app).checked(),
        [false, true, true, false],
        "the suggested"
    );

    pressed(&mut app, [key(KeyCode::Esc)]);
    assert!(matches!(
        files_list(&app).panel(),
        Some(Panel::Encryption(EncryptionChoice::Values))
    ));
    choose_to_convert(&mut app, []);
    let inspection = testing::env_inspection(Encryption::File);
    pressed(&mut app, [done(Outcome::Inspected(inspection))]);
    pressed(&mut app, [ch('j'), ch(' '), ch('j'), ch(' ')]);
    assert!(!choosing(&app).any_checked());
    pressed(&mut app, [key(KeyCode::Enter)]);
    assert!(!choosing(&app).any_checked(), "Enter does nothing");
    pressed(&mut app, [ch('k'), ch(' '), key(KeyCode::Enter)]);
    assert!(matches!(
        app.screen(),
        Screen::ConfirmConvert(_, to) if *to == testing::values(&["API_TOKEN"])
    ));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Detail(
                "change        ~/.env, encrypted → 1 value encrypted: API_TOKEN".to_owned()
            ),
            Note::Warning(
                "Only the chosen values of ~/.env stay encrypted. Anyone who can read the remote \
                 can read the rest after Sync."
                    .to_owned()
            ),
            Note::Warning(
                "~/.env: the values of DB_URL look secret but stay not encrypted.".to_owned()
            ),
            Note::Hint(SYNC_FIRST_HINT),
        ]
    );
    pressed(&mut app, [ch('n')]);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(files_list(&app).panel().is_none());
    assert_eq!(app.take_notes(), [convert_question_entered("no")]);
    pressed(&mut app, [ch('e')]);
    assert!(
        matches!(
            files_list(&app).panel(),
            Some(Panel::Encryption(EncryptionChoice::File))
        ),
        "the encryption stays"
    );
}

#[test]
fn other_values_are_noted_with_what_they_leave_and_what_they_add() {
    let current = testing::values(&["API_TOKEN"]);
    let mut app = testing::listing_tracked_env(current.clone());
    choose_to_convert(&mut app, []);
    pressed(
        &mut app,
        [done(Outcome::Inspected(testing::env_inspection(
            current.clone(),
        )))],
    );
    assert_eq!(
        choosing(&app).checked(),
        [false, true, false, false],
        "the current"
    );
    pressed(&mut app, [key(KeyCode::Enter)]);
    assert!(matches!(app.screen(), Screen::Files(_)), "the same values");
    assert!(files_list(&app).panel().is_none());
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Info(
            "~/.env is already 1 value encrypted: API_TOKEN.".to_owned()
        ))
    );

    choose_to_convert(&mut app, []);
    pressed(
        &mut app,
        [done(Outcome::Inspected(testing::env_inspection(current)))],
    );
    app.take_notes();
    pressed(
        &mut app,
        [ch('j'), ch(' '), ch('j'), ch(' '), key(KeyCode::Enter)],
    );
    assert_eq!(
        app.take_notes(),
        [
            Note::Detail(
                "change        ~/.env, 1 value encrypted: API_TOKEN → 1 value encrypted: DB_URL"
                    .to_owned()
            ),
            Note::Warning(
                "The values of API_TOKEN in ~/.env will not be encrypted. Anyone who can read \
                 the remote can read them after Sync."
                    .to_owned()
            ),
            Note::Hint(EARLIER_COMMITS_HINT),
            Note::Hint(SYNC_FIRST_HINT),
        ]
    );
}

#[test]
fn dropped_values_are_warned_about_once_and_only_while_the_file_assigns_them() {
    let current = testing::values(&["API_TOKEN", "GONE", "PORT"]);
    let mut app = testing::listing_tracked_env(current.clone());
    choose_to_convert(&mut app, []);
    pressed(
        &mut app,
        [done(Outcome::Inspected(testing::env_inspection(current)))],
    );
    app.take_notes();
    // Unchecks PORT and API_TOKEN, then checks DB_URL. The file no longer assigns GONE.
    pressed(
        &mut app,
        [
            ch(' '),
            ch('j'),
            ch(' '),
            ch('j'),
            ch(' '),
            key(KeyCode::Enter),
        ],
    );
    assert!(matches!(
        app.screen(),
        Screen::ConfirmConvert(_, to) if *to == testing::values(&["DB_URL"])
    ));
    assert_eq!(
        app.take_notes()[1..3],
        [
            Note::Warning(
                "The values of API_TOKEN, PORT in ~/.env will not be encrypted. Anyone who can \
                 read the remote can read them after Sync."
                    .to_owned()
            ),
            Note::Hint(EARLIER_COMMITS_HINT),
        ]
    );
}

#[test]
fn values_to_none_or_file_and_none_to_values_are_noted() {
    let current = testing::values(&["API_TOKEN"]);
    // Each row: the current encryption, the keys in the menu, the keys in the value picker, the
    // encryption asked about, and the notes.
    let cases = [
        (
            current.clone(),
            vec![ch('j')],
            vec![],
            Encryption::None,
            vec![
                Note::Heading("Files"),
                Note::Detail(
                    "change        ~/.env, 1 value encrypted: API_TOKEN → not encrypted".to_owned(),
                ),
                Note::Warning(
                    "~/.env is not encrypted and has names that look like secrets: API_TOKEN, \
                     DB_URL."
                        .to_owned(),
                ),
                Note::Hint(SYNC_FIRST_HINT),
            ],
        ),
        (
            current,
            vec![ch('k')],
            vec![],
            Encryption::File,
            vec![
                Note::Heading("Files"),
                Note::Detail(
                    "change        ~/.env, 1 value encrypted: API_TOKEN → encrypted".to_owned(),
                ),
                Note::Hint(EARLIER_COMMITS_HINT),
                Note::Hint(SYNC_FIRST_HINT),
            ],
        ),
        (
            Encryption::None,
            vec![ch('k')],
            vec![key(KeyCode::Enter)],
            testing::values(&["API_TOKEN", "DB_URL"]),
            vec![
                Note::Heading("Files"),
                Note::Detail(
                    "change        ~/.env, not encrypted → 2 values encrypted: API_TOKEN, DB_URL"
                        .to_owned(),
                ),
                Note::Hint(EARLIER_COMMITS_HINT),
                Note::Hint(SYNC_FIRST_HINT),
            ],
        ),
    ];
    for (current, menu, picker, target, notes) in cases {
        let mut app = testing::listing_tracked_env(current.clone());
        choose_to_convert(&mut app, menu);
        let inspection = testing::env_inspection(current);
        pressed(&mut app, [done(Outcome::Inspected(inspection))]);
        pressed(&mut app, picker);
        assert!(
            matches!(app.screen(), Screen::ConfirmConvert(_, to) if *to == target),
            "{target:?}"
        );
        assert_eq!(app.take_notes(), notes);
    }
}

#[test]
fn a_stronger_encryption_notes_the_earlier_commits() {
    let mut app = testing::listing_tracked_env(Encryption::None);
    choose_to_convert(&mut app, [ch('k'), ch('k')]);
    let inspection = testing::env_inspection(Encryption::None);
    pressed(&mut app, [done(Outcome::Inspected(inspection))]);
    assert!(matches!(
        app.screen(),
        Screen::ConfirmConvert(_, Encryption::File)
    ));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Files"),
            Note::Detail("change        ~/.env, not encrypted → encrypted".to_owned()),
            Note::Hint(EARLIER_COMMITS_HINT),
            Note::Hint(SYNC_FIRST_HINT),
        ]
    );
    pressed(&mut app, [key(KeyCode::Esc)]);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [convert_question_entered("no")]);
}

#[test]
fn a_file_read_with_the_chosen_encryption_is_noted_as_already_having_it() {
    for (shown, steps, stored, already) in [
        (
            Encryption::None,
            [ch('k'), ch('k')],
            Encryption::File,
            "~/.env is already encrypted.",
        ),
        (
            Encryption::File,
            [ch('j'), ch('j')],
            Encryption::None,
            "~/.env is already not encrypted.",
        ),
    ] {
        let mut app = testing::listing_tracked_env(shown);
        choose_to_convert(&mut app, steps);
        let inspection = testing::env_inspection(stored.clone());
        pressed(&mut app, [done(Outcome::Inspected(inspection))]);
        assert!(matches!(app.screen(), Screen::Files(_)), "nothing is asked");
        assert!(files_list(&app).panel().is_none());
        assert_eq!(
            app.take_notes(),
            [Note::Heading("Files"), Note::Info(already.to_owned())]
        );
        let item = &files_list(&app).items()[0];
        assert_eq!(item.encryption, stored, "the list shows what was read");
        assert!(
            matches!(&item.row.state, FileState::Tracked { encryption, .. } if *encryption == stored)
        );
    }
}

#[test]
fn values_without_a_variable_to_check_fail_back_to_the_list_saying_why() {
    let no_values = "~/.env has no values that can be encrypted.";
    for (variables, failure) in [
        (
            crate::ops::files::Variables::NotUtf8,
            "~/.env is not text, so its values cannot be encrypted.",
        ),
        (
            crate::ops::files::Variables::Unparseable { line: 2 },
            "Line 2 of ~/.env is not NAME=value, so its values cannot be encrypted.",
        ),
        (crate::ops::files::Variables::Offered(Vec::new()), no_values),
        (
            crate::ops::files::Variables::Offered(vec![crate::ops::files::Variable {
                name: "NOTE".to_owned(),
                suggested: false,
                open_end: Some(crate::data::syntax::dotenv::OpenEnd::Quote),
            }]),
            no_values,
        ),
    ] {
        let mut app = testing::listing_tracked_env(Encryption::File);
        choose_to_convert(&mut app, [ch('j')]);
        let mut inspection = testing::env_inspection(Encryption::File);
        inspection.scan.variables = variables;
        pressed(&mut app, [done(Outcome::Inspected(inspection))]);
        assert!(matches!(app.screen(), Screen::Files(_)));
        assert!(files_list(&app).panel().is_none());
        assert_eq!(
            app.take_notes(),
            [Note::Heading("Files"), Note::Failed(failure.to_owned())]
        );
    }
}

#[test]
fn a_cancelled_read_or_change_goes_back_to_the_list() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    pressed(&mut app, [asked(Question::Passphrase { retry: false })]);
    assert!(matches!(
        app.update(key(KeyCode::Esc)),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    app.take_notes();
    pressed(&mut app, [done(Outcome::Cancelled)]);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::Info(report::CANCELLED.to_owned())]);

    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    let inspection = testing::env_inspection(Encryption::File);
    pressed(&mut app, [done(Outcome::Inspected(inspection))]);
    app.update(ch('y'));
    app.take_notes();
    pressed(&mut app, [done(Outcome::Cancelled)]);
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert_eq!(app.take_notes(), [Note::Info(report::CANCELLED.to_owned())]);
}

#[test]
fn a_failed_read_or_change_reads_the_list_again() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::WrongPassphrase))),
        Some(Effect::Run(Job::ListFiles(_)))
    ));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(matches!(
        app.take_notes()[..],
        [Note::Heading("Files"), Note::Failed(_)]
    ));
    pressed(&mut app, [done(Outcome::Files(Vec::new()))]);
    assert_eq!(files_list(&app).items().len(), 0);

    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    let inspection = testing::env_inspection(Encryption::File);
    pressed(&mut app, [done(Outcome::Inspected(inspection))]);
    app.update(ch('y'));
    app.take_notes();
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::NothingToCommit))),
        Some(Effect::Run(Job::ListFiles(_)))
    ));
    assert!(matches!(app.screen(), Screen::Files(_)));
    assert!(matches!(app.take_notes()[..], [Note::Failed(_)]));
}

#[test]
fn ctrl_c_while_reading_the_file_quits_when_it_is_read() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    app.take_notes();
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(app.take_notes()[..], [Note::Hint(_)]));
    let inspection = testing::env_inspection(Encryption::File);
    assert!(matches!(
        app.update(done(Outcome::Inspected(inspection))),
        Some(Effect::Quit)
    ));
    assert_eq!(app.take_notes(), [], "nothing is asked");

    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    app.update(ctrl('c'));
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::WrongPassphrase))),
        Some(Effect::Quit)
    ));
    assert_eq!(app.running_label(), None, "nothing is listed again");
}

#[test]
fn a_passphrase_question_while_reading_the_file_is_cancelled_by_ctrl_c() {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(asked(Question::Passphrase { retry: false })),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    assert!(matches!(
        app.update(done(Outcome::Cancelled)),
        Some(Effect::Quit)
    ));

    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    pressed(&mut app, [asked(Question::Passphrase { retry: false })]);
    assert!(matches!(
        app.update(ctrl('c')),
        Some(Effect::Answer(Answer::Passphrase(None)))
    ));
    assert!(matches!(app.screen(), Screen::Busy("Quitting…")));
    assert!(matches!(
        app.update(done(Outcome::Cancelled)),
        Some(Effect::Quit)
    ));
}

/// An app changing the encryption of `~/.env` from file encryption to none, with no notes left.
fn converting() -> App {
    let mut app = testing::listing_tracked_env(Encryption::File);
    choose_to_convert(&mut app, [ch('j'), ch('j')]);
    let inspection = testing::env_inspection(Encryption::File);
    pressed(&mut app, [done(Outcome::Inspected(inspection))]);
    assert!(matches!(
        app.update(ch('y')),
        Some(Effect::Run(Job::Convert(..)))
    ));
    app.take_notes();
    app
}

#[test]
fn ctrl_c_while_changing_the_encryption_quits_when_the_change_ends() {
    let mut app = converting();
    assert!(app.update(ctrl('c')).is_none());
    app.take_notes();
    let converted = testing::env_converted(Encryption::File, Encryption::None);
    assert!(matches!(
        app.update(done(Outcome::Converted(converted))),
        Some(Effect::Quit)
    ));
    assert_eq!(
        app.take_notes()[0],
        Note::Done("Changed the encryption of ~/.env.".to_owned()),
        "the result is still noted"
    );

    let mut app = converting();
    app.update(ctrl('c'));
    app.take_notes();
    assert!(matches!(
        app.update(done(Outcome::Failed(Error::NothingToCommit))),
        Some(Effect::Quit)
    ));
    assert_eq!(app.running_label(), None, "nothing is listed again");
    assert!(matches!(app.take_notes()[..], [Note::Failed(_)]));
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
fn a_pasted_passphrase_is_answered_as_a_secret_on_one_line() {
    let mut app = asking(Question::Passphrase { retry: false });
    app.take_notes();
    typed(&mut app, "a");
    assert!(app.update(paste("se\tcret\n")).is_none());
    assert!(matches!(app.screen(), Screen::Ask(Ask::Passphrase { .. })));
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::Passphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), "asecret");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(app.take_notes(), [Note::entered("Passphrase", "•••••••")]);
}

#[test]
fn a_pasted_new_passphrase_goes_into_the_entry_being_typed() {
    let mut app = asking(Question::NewPassphrase);
    app.update(paste("twelve chars\n"));
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(
        app.screen(),
        Screen::Ask(Ask::NewPassphrase {
            confirming: true,
            ..
        })
    ));
    app.update(paste("twelve chars"));
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::NewPassphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), "twelve chars");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn debug_output_never_shows_a_paste_or_a_passphrase() {
    assert_eq!(format!("{:?}", paste("hunter2")), "Paste(7 chars)");
    let mut app = asking(Question::Passphrase { retry: false });
    typed(&mut app, "hunter2");
    let screen = format!("{:?}", app.screen());
    assert!(!screen.contains("hunter2"), "{screen}");
}

#[test]
fn a_pasted_passphrase_cut_at_the_buffer_is_noted_without_its_text() {
    let long = format!("{}tail", "s".repeat(SECRET_BYTES));
    let mut app = asking(Question::NewPassphrase);
    app.take_notes();
    app.update(paste(&long));
    let notes = app.take_notes();
    assert_eq!(notes, [Note::Warning(secret_paste_cut())]);
    assert_eq!(
        secret_paste_cut(),
        "Only part of the paste was kept: a passphrase holds up to 256 bytes."
    );
    app.update(key(KeyCode::Enter));
    app.update(paste(&long));
    assert_eq!(app.take_notes(), [Note::Warning(secret_paste_cut())]);
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::NewPassphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), &long[..SECRET_BYTES]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_paste_is_ignored_where_nothing_is_typed() {
    let mut app = testing::app("Mac");
    app.start();
    assert!(app.update(paste("x")).is_none());
    assert!(matches!(app.screen(), Screen::Busy(_)));
    app.update(done(Outcome::NoDataRepo));
    app.take_notes();
    assert!(app.update(paste("j")).is_none());
    assert!(matches!(
        app.screen(),
        Screen::FirstRunTheme(theme::DEFAULT)
    ));
    assert_eq!(app.appearance(), theme::DEFAULT);

    let mut app = opened();
    assert!(app.update(paste("q")).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));

    let mut app = asking(Question::Confirm(SyncPlan::default()));
    app.take_notes();
    assert!(app.update(paste("y")).is_none());
    assert!(matches!(app.screen(), Screen::Ask(Ask::Confirm)));
    assert_eq!(app.take_notes(), []);

    let mut app = in_settings();
    assert!(app.update(paste("j")).is_none());
    assert!(matches!(
        app.screen(),
        Screen::Settings(SettingsItem::MachineName)
    ));

    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(Error::NotADataRepo)));
    assert!(app.update(paste("r")).is_none());
    assert!(matches!(app.screen(), Screen::Stopped { .. }));
}

/// An app started after the last check found version 9.1.2701010, asked about when `ask`.
fn with_newer(ask: bool) -> App {
    let version = "9.1.2701010".parse().unwrap();
    let mut app = testing::app("Mac").with_newer(Some(Newer { version, ask }));
    app.start();
    app.take_notes();
    app
}

fn open_done() -> Event {
    done(Outcome::Opened {
        merge_undone: false,
    })
}

fn installed() -> Event {
    done(Outcome::Updated(Updated::Installed {
        version: "9.1.2701010".parse().unwrap(),
        program: "/bin/kumo".into(),
    }))
}

/// The hint and the command after a failed update.
fn by_hand() -> [Note; 2] {
    [
        Note::Hint("To install the latest kumo by hand, run:"),
        Note::Detail(
            "curl -fsSL https://raw.githubusercontent.com/oxvx/kumo/main/install.sh | sh"
                .to_owned(),
        ),
    ]
}

#[test]
fn a_newer_version_is_asked_about_before_the_menu_once() {
    let mut app = with_newer(true);
    app.update(open_done());
    assert!(matches!(app.screen(), Screen::UpdateOffer(_)));
    for ignored in [
        key(KeyCode::Enter),
        ch('s'),
        ch('f'),
        ch('o'),
        ch('q'),
        ch(' '),
        paste("u"),
    ] {
        assert!(app.update(ignored).is_none());
        assert!(matches!(app.screen(), Screen::UpdateOffer(_)));
    }
    assert!(app.update(ch('l')).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert!(app.update_available());
    assert_eq!(app.take_notes(), []);

    let mut app = with_newer(true);
    app.update(open_done());
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));

    let mut app = with_newer(false);
    app.update(open_done());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert!(app.update_available());
}

#[test]
fn a_newer_version_is_not_asked_about_after_the_first_run() {
    let mut app = with_newer(true);
    picked_theme(&mut app);
    typed(&mut app, "/tmp/remote.git");
    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Enter));
    app.update(open_done());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
}

#[test]
fn skipping_a_version_is_recorded() {
    let mut app = with_newer(true);
    app.update(open_done());
    match app.update(ch('x')) {
        Some(Effect::SkipVersion(version)) => assert_eq!(version.to_string(), "9.1.2701010"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert_eq!(
        app.take_notes(),
        [Note::Info(
            "Skipped kumo 9.1.2701010. Update in the menu still installs it.".to_owned()
        )]
    );
    assert!(app.update_available());
}

#[test]
fn an_update_restarts_kumo() {
    let mut app = with_newer(true);
    app.update(open_done());
    assert!(matches!(
        app.update(ch('u')),
        Some(Effect::Run(Job::Update))
    ));
    assert_eq!(app.running_label(), Some("Updating kumo…"));
    assert!(matches!(
        app.update(installed()),
        Some(Effect::Restart(program)) if program == std::path::Path::new("/bin/kumo")
    ));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Update"),
            Note::Done("Updated kumo to 9.1.2701010. Restarting…".to_owned())
        ]
    );
}

#[test]
fn ctrl_c_during_an_update_quits_without_restarting() {
    let mut app = opened();
    app.update(ch('u'));
    assert!(app.update(ctrl('c')).is_none());
    app.take_notes();
    assert!(matches!(app.update(installed()), Some(Effect::Quit)));
    assert_eq!(
        app.take_notes(),
        [Note::Done("Updated kumo to 9.1.2701010.".to_owned())]
    );
}

#[test]
fn an_update_from_the_menu_that_finds_nothing_newer_goes_back() {
    let mut app = with_newer(false);
    app.update(open_done());
    for _ in 0..3 {
        app.update(key(KeyCode::Right));
    }
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Update)));
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::Update))
    ));
    assert!(
        app.update(done(Outcome::Updated(Updated::UpToDate)))
            .is_none()
    );
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
    assert!(!app.update_available());
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Done(format!(
            "kumo {VERSION} is the latest version."
        )))
    );
}

#[test]
fn a_failed_update_shows_how_to_install_by_hand() {
    let mut app = opened();
    let mut failed = |error| {
        app.update(ch('u'));
        app.take_notes();
        assert!(app.update(done(Outcome::Failed(error))).is_none());
        assert!(matches!(app.screen(), Screen::Menu(MenuItem::Sync)));
        app.take_notes()
    };
    let notes = failed(Error::BadRelease("its file does not match its SHA-256"));
    assert_eq!(
        notes[0],
        Note::Failed(
            "the latest release of kumo cannot be installed: its file does not match its SHA-256"
                .to_owned()
        )
    );
    assert_eq!(notes[1..], by_hand());
    let notes = failed(Error::RateLimited);
    assert_eq!(notes[1], Note::Hint("Try again in an hour."));
    assert_eq!(notes[2..], by_hand());
    let notes = failed(Error::DownloadFailed {
        reason: "HTTP status 500".to_owned(),
    });
    assert_eq!(
        notes[1],
        Note::Hint("Check your network, or try again later.")
    );
    assert_eq!(notes[2..], by_hand());
    let notes = failed(Error::ReleaseNotFound);
    assert_eq!(
        notes,
        [Note::Failed("GitHub has no release of kumo".to_owned())]
    );
}

#[test]
fn a_data_format_that_is_not_supported_offers_the_update() {
    let unsupported = || Error::UnsupportedFormat { found: 9 };
    let mut app = testing::app("Mac");
    app.start();
    app.update(done(Outcome::Failed(unsupported())));
    assert!(matches!(app.screen(), Screen::Stopped { update: true }));
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Hint("Press u to update kumo."))
    );
    assert!(matches!(
        app.update(ch('u')),
        Some(Effect::Run(Job::Update))
    ));
    app.update(done(Outcome::Updated(Updated::UpToDate)));
    assert!(matches!(app.screen(), Screen::Stopped { update: true }));
    app.update(ch('u'));
    assert!(matches!(app.update(installed()), Some(Effect::Restart(_))));

    let mut app = opened();
    app.update(ch('s'));
    app.update(done(Outcome::Failed(unsupported())));
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Hint("Choose Update in the menu, then try again."))
    );

    let mut app = submitted_first_run("/tmp/remote.git");
    app.update(done(Outcome::Failed(unsupported())));
    assert!(matches!(app.screen(), Screen::FirstRun(_)));
    let notes = app.take_notes();
    assert_eq!(
        notes[notes.len() - 2..],
        [
            Note::Hint(
                "Quit kumo and start it again after installing the latest one with this command:"
            ),
            by_hand()[1].clone()
        ]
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
        assert_eq!(app.take_notes(), [Note::entered(SYNC_QUESTION, "no")]);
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

/// `~/.a` weakened from file encryption to none.
fn weakened_a() -> crate::sync::Weakened {
    crate::sync::Weakened {
        path: "~/.a".parse().unwrap(),
        before: crate::data::entry::Encryption::File,
        after: crate::data::entry::Encryption::None,
    }
}

#[test]
fn a_plan_that_only_weakens_an_entry_warns_before_the_commits() {
    let plan = SyncPlan {
        divergence: Some(crate::git::Divergence {
            ahead: 0,
            behind: 1,
        }),
        weakened: vec![weakened_a()],
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Warning("Encryption weakened: ~/.a, encrypted → not encrypted.".to_owned()),
            Note::Info("0 commits to push · 1 commit to pull".to_owned()),
        ]
    );
}

#[test]
fn a_plan_warns_of_exposed_secrets_after_its_files_and_before_the_commits() {
    use crate::sync::Exposed;
    use crate::sync::safety::SecretWarning;
    let plan = SyncPlan {
        send: vec!["~/.b".parse().unwrap()],
        divergence: Some(crate::git::Divergence {
            ahead: 2,
            behind: 1,
        }),
        weakened: vec![weakened_a()],
        exposed: vec![Exposed {
            path: "~/.b".parse().unwrap(),
            warning: SecretWarning {
                names: ["A_KEY", "B_KEY", "C_KEY", "D_KEY"]
                    .map(str::to_owned)
                    .into(),
                private_key: true,
                ..crate::sync::safety::scan(b"#OLD_KEY=1\n")
            },
        }],
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("1 send · 0 receive · 0 forget".to_owned()),
            Note::Detail("send    ~/.b".to_owned()),
            Note::Warning("Encryption weakened: ~/.a, encrypted → not encrypted.".to_owned()),
            Note::Warning(
                "~/.b holds a private key that is not encrypted. Anyone who can read the remote \
                 can read it after Sync."
                    .to_owned()
            ),
            Note::Warning(
                "The values of A_KEY, B_KEY, C_KEY and 1 more in ~/.b look secret and are not \
                 encrypted. Anyone who can read the remote can read them after Sync."
                    .to_owned()
            ),
            Note::Warning(
                "~/.b has commented-out values of OLD_KEY. Comments are not encrypted, so anyone \
                 who can read the remote can read them after Sync."
                    .to_owned()
            ),
            Note::Info("2 commits to push · 1 commit to pull".to_owned()),
        ]
    );
}

#[test]
fn a_plan_in_step_with_the_remote_notes_no_commits() {
    let plan = SyncPlan {
        receive: vec!["~/.a".parse().unwrap()],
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
            Note::Info("0 send · 1 receive · 0 forget".to_owned()),
            Note::Detail("receive ~/.a".to_owned()),
        ]
    );
}

#[test]
fn only_the_forget_line_of_a_path_gets_the_note() {
    let path: crate::fs::home::HomePath = "~/.a".parse().unwrap();
    let plan = SyncPlan {
        receive: vec![path.clone()],
        forget: vec![path.clone()],
        forget_edited: [path].into(),
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    let notes = app.take_notes();
    assert_eq!(
        notes[2..4],
        [
            Note::Detail("receive ~/.a".to_owned()),
            Note::Detail(
                "forget  ~/.a; this Mac's changes since the last sync are not sent".to_owned()
            ),
        ]
    );
}

#[test]
fn a_plan_notes_the_forgotten_files_changed_on_this_mac() {
    let plan = SyncPlan {
        receive: vec!["~/.c".parse().unwrap()],
        forget: vec!["~/.a".parse().unwrap(), "~/.b".parse().unwrap()],
        forget_edited: ["~/.b".parse().unwrap()].into(),
        divergence: Some(crate::git::Divergence {
            ahead: 0,
            behind: 1,
        }),
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Info("0 send · 1 receive · 2 forget".to_owned()),
            Note::Detail("receive ~/.c".to_owned()),
            Note::Detail("forget  ~/.a".to_owned()),
            Note::Detail(
                "forget  ~/.b; this Mac's changes since the last sync are not sent".to_owned()
            ),
            Note::Info("0 commits to push · 1 commit to pull".to_owned()),
            Note::Hint("Forgotten entries are no longer synced; their files stay."),
        ]
    );
}

#[test]
fn a_plan_for_an_empty_remote_warns_that_everything_is_pushed_again() {
    let mut app = asking(Question::Confirm(SyncPlan::default()));
    assert_eq!(
        app.take_notes(),
        [
            Note::Heading("Sync"),
            Note::Warning(
                "The remote is empty. Sync pushes every commit of this Mac again, with earlier \
                 versions of its files. Make sure that the remote is private."
                    .to_owned()
            )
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
        ..testing::resolving_plan()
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
            Note::Detail("keep    ~/.b from the synced version".to_owned()),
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
    assert_eq!(app.take_notes(), [Note::entered(SYNC_QUESTION, "yes")]);
}

#[test]
fn a_plan_with_only_a_merge_is_noted_and_confirmed() {
    let plan = SyncPlan {
        merged: vec![crate::sync::Merged {
            path: "~/.a".parse().unwrap(),
            kind: crate::sync::ConflictKind::Home,
        }],
        ..SyncPlan::default()
    };
    let mut app = asking(Question::Confirm(plan));
    let notes = app.take_notes();
    assert_eq!(
        notes[1..3],
        [
            Note::Info("0 send · 0 receive · 0 forget · 1 merge".to_owned()),
            Note::Detail(
                "merge   ~/.a: edits from this Mac and the synced version combined".to_owned()
            ),
        ]
    );
    assert!(matches!(
        app.update(ch('y')),
        Some(Effect::Answer(Answer::Confirm(true)))
    ));
}

#[test]
fn a_new_passphrase_must_be_typed_twice_alike() {
    let mut app = asking(Question::NewPassphrase);
    app.take_notes();
    typed(&mut app, "first passphrase");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    typed(&mut app, "second passphrase");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert!(matches!(
        app.screen(),
        Screen::Ask(Ask::NewPassphrase {
            confirming: false,
            ..
        })
    ));
    assert!(matches!(&app.take_notes()[..], [Note::Failed(_)]));
    typed(&mut app, "same passphrase");
    app.update(key(KeyCode::Enter));
    typed(&mut app, "same passphrase");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Answer(Answer::NewPassphrase(Some(p)))) => {
            assert_eq!(p.expose_secret(), "same passphrase");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_new_passphrase_needs_at_least_twelve_characters() {
    let mut app = asking(Question::NewPassphrase);
    assert_eq!(
        app.take_notes().last(),
        Some(&Note::Info(
            "The first file needs a new passphrase. Every Mac asks for it, and it cannot be \
             recovered. Use at least 12 characters."
                .to_owned()
        ))
    );
    // Hangul syllables take 3 bytes each in UTF-8.
    for short in ["abcdefghijk", &"가".repeat(11)] {
        typed(&mut app, short);
        assert!(app.update(key(KeyCode::Enter)).is_none());
        match app.screen() {
            Screen::Ask(Ask::NewPassphrase {
                first,
                confirming: false,
                ..
            }) => assert!(first.is_empty(), "{short}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            app.take_notes(),
            [Note::Failed(
                "The passphrase needs at least 12 characters. Type it again.".to_owned()
            )],
            "{short}"
        );
    }

    for long in ["abcdefghijkl", &"가".repeat(12)] {
        let mut app = asking(Question::NewPassphrase);
        app.take_notes();
        typed(&mut app, long);
        assert!(app.update(key(KeyCode::Enter)).is_none());
        assert!(
            matches!(
                app.screen(),
                Screen::Ask(Ask::NewPassphrase {
                    confirming: true,
                    ..
                })
            ),
            "{long}"
        );
        assert_eq!(app.take_notes(), [], "{long}");
        typed(&mut app, long);
        match app.update(key(KeyCode::Enter)) {
            Some(Effect::Answer(Answer::NewPassphrase(Some(p)))) => {
                assert_eq!(p.expose_secret(), long);
            }
            other => panic!("{other:?}"),
        }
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
    Question::Choose(testing::conflict(kind, Some(mine), Some(theirs)))
}

#[test]
fn a_conflict_is_noted_with_its_diff_then_asked() {
    let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
    let notes = app.take_notes();
    assert_eq!(
        notes[..2],
        [
            Note::Heading("Sync"),
            Note::Info("~/.zshrc on this Mac differs from the synced version.".to_owned())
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
        Screen::Ask(Ask::Choose { path, kind: ConflictKind::Home, first_sync: false })
            if path.as_str() == "~/.zshrc"
    ));

    let cases = [
        (
            testing::conflict(ConflictKind::Repository, Some(b"a\n"), Some(b"b\n")),
            "~/.zshrc changed on this Mac and on the remote since the last sync.",
        ),
        (
            testing::conflict(ConflictKind::Repository, None, Some(b"b\n")),
            "~/.zshrc changed on the remote but is no longer synced on this Mac.",
        ),
        (
            testing::conflict(ConflictKind::Repository, Some(b"a\n"), None),
            "~/.zshrc changed on this Mac but is no longer synced on the remote.",
        ),
    ];
    for (one_removed, info) in cases {
        let mut app = asking(Question::Choose(one_removed));
        assert_eq!(app.take_notes()[1], Note::Info(info.to_owned()));
    }
}

#[test]
fn a_file_this_mac_no_longer_syncs_is_compared_with_its_home_file() {
    let mut conflict = testing::conflict(ConflictKind::Repository, None, Some(b"a\nb\n"));
    conflict.home_file = Some(b"a\n".to_vec());
    let mut app = asking(Question::Choose(conflict));
    let notes = app.take_notes();
    let Note::Diff(lines) = &notes[2] else {
        panic!("{notes:?}");
    };
    assert_eq!(lines[0].text, "- this Mac · + the remote");
    let changed: Vec<_> = lines
        .iter()
        .filter(|l| matches!(l.kind, DiffKind::Added | DiffKind::Removed))
        .map(|l| (l.kind, l.text.as_str()))
        .collect();
    assert_eq!(changed, [(DiffKind::Added, "b")]);
}

#[test]
fn m_keeps_this_mac_and_r_keeps_the_other_version() {
    use ConflictKind::*;
    for (kind, letter, choice, kept) in [
        (Repository, 'm', Choice::Mine, "this Mac"),
        (Repository, 'r', Choice::Theirs, "the remote"),
        (Home, 'm', Choice::Mine, "this Mac"),
        (Home, 'r', Choice::Theirs, "the synced version"),
    ] {
        let mut app = asking(conflict(kind, b"a\n", b"b\n"));
        app.take_notes();
        assert!(app.update(key(KeyCode::Enter)).is_none());
        match app.update(ch(letter)) {
            Some(Effect::Answer(Answer::Choose(Some(answer)))) => assert_eq!(answer, choice),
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
        Some(Effect::Answer(Answer::Choose(None)))
    ));
    assert_eq!(app.take_notes(), []);

    let mut app = asking(conflict(ConflictKind::Home, b"a\n", b"b\n"));
    assert!(matches!(
        app.update(ctrl('c')),
        Some(Effect::Answer(Answer::Choose(None)))
    ));
    assert!(matches!(
        app.update(asked(conflict(ConflictKind::Home, b"a\n", b"b\n"))),
        Some(Effect::Answer(Answer::Choose(None)))
    ));
}

#[test]
fn an_undone_merge_is_noted_when_opening() {
    let mut app = testing::app("Mac");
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

/// An app on Settings of a Mac named `Mac`, with the cursor on the machine name and no notes left.
fn in_settings() -> App {
    let status = RepoStatus {
        machine_name: "Mac".parse().unwrap(),
        tracked: 0,
        last_sync: None,
        unpushed: None,
        remote_url: None,
    };
    let mut app = testing::on_menu(Some(status));
    assert!(app.update(ch('o')).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.take_notes(), [Note::Banner]);
    app
}

/// The item under the cursor while Settings is on the screen.
fn on_settings(app: &App) -> Option<SettingsItem> {
    match app.screen() {
        Screen::Settings(item) => Some(*item),
        _ => None,
    }
}

/// The theme under the cursor of the theme picker of Settings.
fn settings_theme_cursor(app: &App) -> Appearance {
    match app.screen() {
        Screen::SettingsTheme(cursor) => *cursor,
        other => panic!("{other:?}"),
    }
}

#[test]
fn o_opens_settings_without_a_note() {
    let mut app = opened();
    assert!(app.update(ch('o')).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.take_notes(), []);
    assert!(app.running_label().is_none());
}

#[test]
fn esc_backs_out_of_each_settings_page_to_its_item_then_the_menu() {
    let mut app = in_settings();
    app.update(key(KeyCode::Up));
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    app.update(key(KeyCode::Down));
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    app.update(ch('j'));
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    app.update(key(KeyCode::Enter));
    assert!(matches!(app.screen(), Screen::SettingsTheme(_)));
    app.update(key(KeyCode::Esc));
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    app.update(ch('k'));
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    app.update(key(KeyCode::Enter));
    assert!(matches!(app.screen(), Screen::Rename(_)));
    app.update(key(KeyCode::Esc));
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert!(matches!(app.screen(), Screen::Menu(MenuItem::Settings)));
    assert_eq!(app.take_notes(), []);
}

#[test]
fn settings_renames_this_mac() {
    let mut app = in_settings();
    app.update(key(KeyCode::Enter));
    let Screen::Rename(input) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(input.text(), "Mac");
    typed(&mut app, " Pro");
    assert!(app.update(key(KeyCode::Esc)).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.take_notes(), []);

    app.update(key(KeyCode::Enter));
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.take_notes(), []);
    assert!(app.running_label().is_none());

    app.update(key(KeyCode::Enter));
    typed(&mut app, " ");
    assert!(app.update(key(KeyCode::Enter)).is_none());
    let Screen::Rename(input) = app.screen() else {
        panic!("{:?}", app.screen());
    };
    assert_eq!(input.text(), "Mac ");
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::Heading("Settings"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");

    app.update(key(KeyCode::Backspace));
    typed(&mut app, " Pro");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::Rename(name))) => assert_eq!(name.as_str(), "Mac Pro"),
        other => panic!("{other:?}"),
    }
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.running_label(), Some("Saving the machine name…"));
    assert_eq!(app.take_notes(), [Note::entered("Machine name", "Mac Pro")]);
    assert!(app.update(done(Outcome::Saved)).is_none());
    assert_eq!(app.take_notes(), [Note::Done("Saved.".to_owned())]);
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert!(app.running_label().is_none());
    assert_eq!(app.status().unwrap().machine_name.as_str(), "Mac Pro");

    app.update(key(KeyCode::Enter));
    typed(&mut app, "2");
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::Rename(_)))
    ));
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.status().unwrap().machine_name.as_str(), "Mac Pro");
    let notes = app.take_notes();
    assert_eq!(notes[0], Note::entered("Machine name", "Mac Pro2"));
    assert!(matches!(notes[1], Note::Failed(_)), "{notes:?}");
}

#[test]
fn a_paste_goes_into_the_new_name_in_settings() {
    let mut app = in_settings();
    app.update(key(KeyCode::Enter));
    assert!(app.update(paste(" Pro\r\n")).is_none());
    assert_eq!(name_input(&app).text(), "Mac Pro");
    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::Rename(name))) => assert_eq!(name.as_str(), "Mac Pro"),
        other => panic!("{other:?}"),
    }
    assert!(app.update(paste("x")).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
}

#[test]
fn a_paste_cut_in_the_new_name_is_noted_under_the_settings_heading() {
    let mut app = in_settings();
    app.update(key(KeyCode::Enter));
    app.update(paste(&"x".repeat(MAX_TEXT_CHARS)));
    assert_eq!(
        app.take_notes(),
        [Note::Heading("Settings"), Note::Warning(text_paste_cut())]
    );
}

#[test]
fn settings_theme_applies_and_reverts_when_saving_fails() {
    let mut app = in_settings();
    app.update(key(KeyCode::Down));
    app.update(key(KeyCode::Enter));
    assert_eq!(settings_theme_cursor(&app), theme::DEFAULT);
    assert!(app.update(key(KeyCode::Enter)).is_none());
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    assert_eq!(app.take_notes(), []);

    app.update(key(KeyCode::Enter));
    app.update(ch('k'));
    app.update(key(KeyCode::Up));
    assert_eq!(settings_theme_cursor(&app), Appearance::Dark);
    app.update(ch('j'));
    assert_eq!(settings_theme_cursor(&app), Appearance::Light);
    assert_eq!(app.appearance(), theme::DEFAULT);
    assert_eq!(app.take_notes(), []);

    match app.update(key(KeyCode::Enter)) {
        Some(Effect::Run(Job::SetTheme(theme))) => assert_eq!(theme, Appearance::Light),
        other => panic!("{other:?}"),
    }
    assert_eq!(app.appearance(), Appearance::Light);
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    assert_eq!(app.running_label(), Some("Saving the theme…"));
    assert_eq!(
        app.take_notes(),
        [Note::Heading("Settings"), Note::entered("Theme", "Light")]
    );
    app.update(done(Outcome::Failed(Error::MachineNotSet)));
    assert_eq!(app.appearance(), theme::DEFAULT);
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
    assert!(matches!(app.take_notes()[..], [Note::Failed(_), ..]));

    app.update(key(KeyCode::Enter));
    app.update(key(KeyCode::Up));
    assert!(matches!(
        app.update(key(KeyCode::Enter)),
        Some(Effect::Run(Job::SetTheme(Appearance::Light)))
    ));
    app.update(done(Outcome::Saved));
    assert_eq!(app.appearance(), Appearance::Light);
    assert_eq!(
        app.take_notes(),
        [
            Note::entered("Theme", "Light"),
            Note::Done("Saved.".to_owned())
        ]
    );
    assert_eq!(on_settings(&app), Some(SettingsItem::Theme));
}

#[test]
fn moved_in_stays_at_either_end_and_ignores_other_keys() {
    let last = THEMES.len() - 1;
    assert_eq!(moved_in(&THEMES, THEMES[0], KeyCode::Down), Some(THEMES[1]));
    assert_eq!(
        moved_in(&THEMES, THEMES[1], KeyCode::Char('k')),
        Some(THEMES[0])
    );
    assert_eq!(moved_in(&THEMES, THEMES[0], KeyCode::Up), Some(THEMES[0]));
    let at_end = moved_in(&THEMES, THEMES[last], KeyCode::Char('j'));
    assert_eq!(at_end, Some(THEMES[last]));
    assert_eq!(moved_in(&THEMES, THEMES[0], KeyCode::Char('x')), None);
    assert_eq!(moved_in(&THEMES, THEMES[0], KeyCode::Enter), None);
}

#[test]
fn keys_are_ignored_while_settings_save() {
    let mut app = in_settings();
    app.update(key(KeyCode::Enter));
    typed(&mut app, "2");
    app.update(key(KeyCode::Enter));
    app.take_notes();
    for event in [key(KeyCode::Down), key(KeyCode::Enter), key(KeyCode::Esc)] {
        assert!(app.update(event).is_none());
        assert!(matches!(
            app.screen(),
            Screen::Settings(SettingsItem::MachineName)
        ));
    }
    assert_eq!(app.take_notes(), []);
    assert!(app.update(ctrl('c')).is_none());
    assert!(matches!(
        app.update(done(Outcome::Saved)),
        Some(Effect::Quit)
    ));
}

#[test]
fn the_settings_heading_is_noted_once_each_time_settings_is_chosen() {
    let mut app = in_settings();
    let rename = |app: &mut App, suffix: &str| {
        app.update(key(KeyCode::Enter));
        typed(app, suffix);
        app.update(key(KeyCode::Enter));
        app.update(done(Outcome::Saved));
    };
    rename(&mut app, "2");
    rename(&mut app, "3");
    let headings = |notes: Vec<Note>| {
        notes
            .iter()
            .filter(|note| **note == Note::Heading("Settings"))
            .count()
    };
    assert_eq!(headings(app.take_notes()), 1);
    app.update(key(KeyCode::Esc));
    app.update(key(KeyCode::Enter));
    assert_eq!(on_settings(&app), Some(SettingsItem::MachineName));
    assert_eq!(app.take_notes(), []);
    rename(&mut app, "4");
    assert_eq!(headings(app.take_notes()), 1);
}

#[test]
fn the_settings_info_is_kept() {
    let app = testing::app("Mac");
    assert_eq!(app.info().repo, PathBuf::from("/h/.kumo/repo"));
    assert!(app.info().exe.is_none());
}

#[test]
fn the_machine_name_suggestion_drops_local() {
    assert_eq!(suggested_machine_name("Work-Mac.local"), "Work-Mac");
    assert_eq!(suggested_machine_name("plain"), "plain");
    assert_eq!(suggested_machine_name(""), "");
    assert_eq!(suggested_machine_name(&"a".repeat(65)), "");
}

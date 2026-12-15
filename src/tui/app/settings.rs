//! The Settings screen: renaming this Mac and changing the theme.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{App, Effect, MenuItem, Note, Report, Screen, Task, moved_in};
use crate::config::{Appearance, MachineName};
use crate::tui::input::{Edit, TextInput};
use crate::tui::wording::{THEMES, theme_label};
use crate::tui::worker::Job;

/// An item of the Settings screen that can be changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SettingsItem {
    MachineName,
    Theme,
}

impl SettingsItem {
    /// Every item, in the order Settings shows them.
    const ALL: [Self; 2] = [Self::MachineName, Self::Theme];
}

impl App {
    /// Moves between the items and opens the one under the cursor; Esc goes back to the menu.
    /// Keys are ignored while a setting is saved.
    pub(super) fn on_settings_key(
        &mut self,
        item: SettingsItem,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        if self.task.is_some() {
            return (Screen::Settings(item), None);
        }
        if let Some(moved) = moved_in(&SettingsItem::ALL, item, key.code) {
            return (Screen::Settings(moved), None);
        }
        match key.code {
            KeyCode::Enter => match item {
                SettingsItem::MachineName => {
                    let name = self.machine_name().map_or("", MachineName::as_str);
                    (Screen::Rename(TextInput::new(name)), None)
                }
                SettingsItem::Theme => (Screen::SettingsTheme(self.appearance), None),
            },
            KeyCode::Esc => (Screen::Menu(MenuItem::Settings), None),
            _ => (Screen::Settings(item), None),
        }
    }

    /// Edits the new name; Enter saves a valid name that differs from the current one.
    pub(super) fn on_rename_key(
        &mut self,
        mut input: TextInput,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        if key.code == KeyCode::Esc {
            return (Screen::Settings(SettingsItem::MachineName), None);
        }
        if input.handle(key) != Edit::Submit {
            return (Screen::Rename(input), None);
        }
        match input.text().parse::<MachineName>() {
            Ok(name) if self.machine_name() == Some(&name) => {
                (Screen::Settings(SettingsItem::MachineName), None)
            }
            Ok(name) => {
                self.note_settings_heading();
                self.note(Note::entered("Machine name", name.to_string()));
                self.save(
                    SettingsItem::MachineName,
                    Task::Rename(name.clone()),
                    Job::Rename(name),
                )
            }
            Err(e) => {
                self.note_settings_heading();
                self.note_report(Report::from_error(&e));
                (Screen::Rename(input), None)
            }
        }
    }

    /// Moves the cursor without using the theme under it; Enter uses and saves a theme other than
    /// the one in use.
    pub(super) fn on_settings_theme_key(
        &mut self,
        cursor: Appearance,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        if let Some(moved) = moved_in(&THEMES, cursor, key.code) {
            return (Screen::SettingsTheme(moved), None);
        }
        match key.code {
            KeyCode::Enter if cursor == self.appearance => {
                (Screen::Settings(SettingsItem::Theme), None)
            }
            KeyCode::Enter => {
                let previous = std::mem::replace(&mut self.appearance, cursor);
                self.note_settings_heading();
                self.note(Note::entered("Theme", theme_label(cursor)));
                self.save(
                    SettingsItem::Theme,
                    Task::SetTheme { previous },
                    Job::SetTheme(cursor),
                )
            }
            KeyCode::Esc => (Screen::Settings(SettingsItem::Theme), None),
            _ => (Screen::SettingsTheme(cursor), None),
        }
    }

    /// Starts `job`, keeping the Settings screen with the cursor on `item` until it ends.
    fn save(&mut self, item: SettingsItem, task: Task, job: Job) -> (Screen, Option<Effect>) {
        let effect = self.run(task, job);
        (Screen::Settings(item), Some(effect))
    }

    fn machine_name(&self) -> Option<&MachineName> {
        self.status().map(|status| &status.machine_name)
    }

    /// Notes the "Settings" heading unless it is noted since Settings was last chosen in the menu.
    pub(super) fn note_settings_heading(&mut self) {
        if !self.settings_heading_noted {
            self.note(Note::Heading("Settings"));
            self.settings_heading_noted = true;
        }
    }
}

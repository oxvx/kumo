//! Changing the encryption of a tracked file from the Files list: reading the file, choosing its
//! values, and the question before the change.

use ratatui::crossterm::event::{KeyCode, KeyEvent};

use super::{
    App, Effect, EncryptionChoice, FileList, Note, Screen, Task, ValuePicker, on_panel_list_key,
    report,
};
use crate::data::entry::{Encryption, EntryId};
use crate::ops::convert::Inspection;
use crate::tui::wording::CONVERT_QUESTION;
use crate::tui::worker::Job;

/// A tracked file of the list read to change its encryption. The file is the item under the
/// cursor of `list`.
#[derive(Debug)]
pub(crate) struct Converting {
    pub(crate) list: Box<FileList>,
    pub(crate) inspection: Inspection,
}

impl App {
    /// Reads the tracked file `id`, the item under the cursor of `list`, to change its encryption
    /// to `to`.
    pub(super) fn inspect(
        &mut self,
        list: Box<FileList>,
        id: EntryId,
        to: EncryptionChoice,
    ) -> (Screen, Option<Effect>) {
        self.note_files_heading();
        self.begin(Task::Inspect { list, to }, Job::Inspect(id))
    }

    /// The screen after reading the item under the cursor of `list` to change its encryption to
    /// `to`. The item first shows the encryption it was read with. Then: the value picker for
    /// values encryption, back to the list with a note when the file already has `to`, or the
    /// question.
    pub(super) fn inspected(
        &mut self,
        mut list: Box<FileList>,
        to: EncryptionChoice,
        inspection: Inspection,
    ) -> Screen {
        list.set_tracked_encryption(inspection.encryption.clone());
        let to = match to {
            EncryptionChoice::File => Encryption::File,
            EncryptionChoice::None => Encryption::None,
            EncryptionChoice::Values => return self.open_value_picker(list, inspection),
        };
        if inspection.encryption == to {
            self.note(Note::Info(report::already(&inspection.path, &to)));
            return Screen::Files(list);
        }
        self.confirm_convert(Box::new(Converting { list, inspection }), to)
    }

    /// The value picker on the variables `inspection` read, or back to `list` with why when it
    /// offers no variable that can be checked.
    fn open_value_picker(&mut self, mut list: Box<FileList>, inspection: Inspection) -> Screen {
        let Some(picker) = ValuePicker::new(&inspection.scan.variables, &inspection.encryption)
        else {
            let failure = report::no_values(&inspection.path, &inspection.scan.variables);
            self.note(Note::Failed(failure));
            return Screen::Files(list);
        };
        list.open_value_picker(picker);
        Screen::ChooseValues(Box::new(Converting { list, inspection }))
    }

    /// Moves and checks in the value picker. Enter with a variable checked asks, or notes that the
    /// file already has those values and goes back to the list; Esc goes back to the encryption
    /// menu.
    pub(super) fn on_choose_values_key(
        &mut self,
        mut converting: Box<Converting>,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        if on_panel_list_key(&mut converting.list, key.code) {
            return (Screen::ChooseValues(converting), None);
        }
        match key.code {
            KeyCode::Enter => match converting.list.take_checked() {
                Some(secrets) => {
                    let to = Encryption::Values(secrets);
                    if to == converting.inspection.encryption {
                        let path = &converting.inspection.path;
                        self.note(Note::Info(report::already(path, &to)));
                        return (Screen::Files(converting.list), None);
                    }
                    (self.confirm_convert(converting, to), None)
                }
                None => (Screen::ChooseValues(converting), None),
            },
            KeyCode::Esc => {
                converting.list.panel_back();
                (Screen::Files(converting.list), None)
            }
            _ => (Screen::ChooseValues(converting), None),
        }
    }

    /// Notes what changing the encryption of the file `converting` read to `to` does, then asks.
    fn confirm_convert(&mut self, converting: Box<Converting>, to: Encryption) -> Screen {
        self.note_all(report::convert_notes(&converting.inspection, &to));
        Screen::ConfirmConvert(converting, to)
    }

    pub(super) fn on_confirm_convert_key(
        &mut self,
        converting: Box<Converting>,
        to: Encryption,
        key: KeyEvent,
    ) -> (Screen, Option<Effect>) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Enter => {
                self.note(Note::entered(CONVERT_QUESTION, "yes"));
                let job = Job::Convert(converting.inspection.id, to);
                self.begin(Task::Convert(converting.list), job)
            }
            KeyCode::Char('n') | KeyCode::Esc => {
                self.note(Note::entered(CONVERT_QUESTION, "no"));
                (Screen::Files(converting.list), None)
            }
            _ => (Screen::ConfirmConvert(converting, to), None),
        }
    }
}

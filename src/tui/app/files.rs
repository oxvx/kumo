//! The Files list: the files kumo offers and tracks, which of them are marked, and where the
//! cursor is.

use crate::data::entry::{Encryption, EntryId};
use crate::data::syntax::{Secrets, Syntax};
use crate::fs::home::HomePath;
use crate::ops::files::{Changes, FileRow, FileState, Group, NewFile, Scan, Variable, Variables};
use crate::sync::safety::Commented;
use crate::tui::input::{Pasted, TextInput};

/// Lines of the list the Files screen shows at most, with the add-path line.
pub(crate) const LIST_LINES: u16 = 12;

/// Lines of variables the value picker shows at most, below its title.
pub(crate) const PICKER_LINES: usize = LIST_LINES as usize - 1;

/// An encryption the encryption menu offers, in the order it shows them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum EncryptionChoice {
    File,
    Values,
    None,
}

impl EncryptionChoice {
    pub(crate) const ALL: [Self; 3] = [Self::File, Self::Values, Self::None];

    pub(crate) fn of(encryption: &Encryption) -> Self {
        match encryption {
            Encryption::File => Self::File,
            Encryption::Values(_) => Self::Values,
            Encryption::None => Self::None,
        }
    }

    /// The choice above this one, skipping [`EncryptionChoice::Values`] unless `values` can be
    /// chosen; this one at the top.
    fn above(self, values: bool) -> Self {
        match self {
            Self::None if values => Self::Values,
            Self::File | Self::Values | Self::None => Self::File,
        }
    }

    /// The choice below this one, like [`EncryptionChoice::above`]; this one at the bottom.
    fn below(self, values: bool) -> Self {
        match self {
            Self::File if values => Self::Values,
            Self::File | Self::Values | Self::None => Self::None,
        }
    }
}

/// What shows in place of the list's lines, for the item under the list's cursor. The list's
/// cursor does not move while a panel is open.
#[derive(Debug)]
pub(crate) enum Panel {
    /// The encryption menu, with its cursor on this choice.
    Encryption(EncryptionChoice),
    Values(ValuePicker),
}

/// The variables of a file to choose the encrypted values of.
#[derive(Debug)]
pub(crate) struct ValuePicker {
    variables: Vec<Variable>,
    /// Whether each of `variables` is checked; one with an open end never is.
    checked: Vec<bool>,
    cursor: usize,
    /// The first variable shown when [`PICKER_LINES`] show.
    top: usize,
}

impl ValuePicker {
    /// The offered `variables`, checked as `encryption` has them when it is values encryption, or
    /// else the suggested ones; one with an open end is never checked. `None` unless
    /// `variables` are [`Variables::choosable`].
    pub(crate) fn new(variables: &Variables, encryption: &Encryption) -> Option<Self> {
        if !variables.choosable() {
            return None;
        }
        let variables = variables.offered().to_vec();
        let checked = variables
            .iter()
            .map(|variable| {
                variable.open_end.is_none()
                    && match encryption {
                        Encryption::Values(secrets) => {
                            secrets.identifiers().contains(&variable.name.as_str())
                        }
                        _ => variable.suggested,
                    }
            })
            .collect();
        Some(Self {
            variables,
            checked,
            cursor: 0,
            top: 0,
        })
    }

    pub(crate) fn variables(&self) -> &[Variable] {
        &self.variables
    }

    pub(crate) fn checked(&self) -> &[bool] {
        &self.checked
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// The first variable shown when [`PICKER_LINES`] show.
    pub(crate) fn top(&self) -> usize {
        self.top
    }

    pub(crate) fn any_checked(&self) -> bool {
        self.checked.contains(&true)
    }

    fn point_at(&mut self, at: usize) {
        self.cursor = at;
        self.top = window(self.top, at, at, PICKER_LINES);
    }

    /// Moves the cursor up a variable; it stays on the first.
    fn move_up(&mut self) {
        self.point_at(self.cursor.saturating_sub(1));
    }

    /// Moves the cursor down a variable; it stays on the last.
    fn move_down(&mut self) {
        self.point_at((self.cursor + 1).min(self.variables.len() - 1));
    }

    /// Checks or unchecks the variable under the cursor unless it has an open end.
    fn toggle(&mut self) {
        if self.variables[self.cursor].open_end.is_none() {
            self.checked[self.cursor] = !self.checked[self.cursor];
        }
    }

    /// The values encryption of the checked variables; `None` when none is checked.
    fn secrets(&self) -> Option<Secrets> {
        let names: Vec<String> = self
            .variables
            .iter()
            .zip(&self.checked)
            .filter(|(_, checked)| **checked)
            .map(|(variable, _)| variable.name.clone())
            .collect();
        Secrets::new(Syntax::Dotenv, names).ok()
    }
}

/// One file of the list.
#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) row: FileRow,
    /// Marked to stop tracking a tracked file, or to add any other file.
    pub(crate) marked: bool,
    /// The encryption of a tracked file, or the one an addable file is added with when marked.
    pub(crate) encryption: Encryption,
}

impl Item {
    /// Whether the file can be marked: a tracked file, or one that can be added.
    pub(crate) fn markable(&self) -> bool {
        matches!(
            self.row.state,
            FileState::Tracked { .. } | FileState::Addable(_)
        )
    }

    /// Whether the file is marked to be added.
    pub(crate) fn adding(&self) -> bool {
        self.marked && matches!(self.row.state, FileState::Addable(_))
    }

    /// Whether the file is marked to stop tracking it.
    pub(crate) fn untracking(&self) -> bool {
        self.marked && matches!(self.row.state, FileState::Tracked { .. })
    }

    /// The id of a tracked file.
    pub(crate) fn tracked_id(&self) -> Option<EntryId> {
        match self.row.state {
            FileState::Tracked { id, .. } => Some(id),
            _ => None,
        }
    }

    /// Whether the encryption of the file can be changed: it is tracked and not marked to stop
    /// tracking it.
    pub(crate) fn convertible(&self) -> bool {
        !self.marked && self.tracked_id().is_some()
    }

    /// Whether the encryption menu of the file offers values encryption: a tracked file, whose
    /// variables are read after it is chosen, or one that [`Item::values_choosable`].
    pub(crate) fn values_in_menu(&self) -> bool {
        self.tracked_id().is_some() || self.values_choosable()
    }

    /// The variables of a file that can be added, when it is a dotenv file.
    fn offered_variables(&self) -> Option<&[Variable]> {
        match &self.row.state {
            FileState::Addable(Scan {
                variables: Variables::Offered(variables),
                ..
            }) => Some(variables),
            _ => None,
        }
    }

    /// Whether the file holds a private key and is added with values encryption, which leaves the
    /// key not encrypted.
    pub(crate) fn private_key_unencrypted(&self) -> bool {
        matches!(
            (&self.encryption, &self.row.state),
            (
                Encryption::Values(_),
                FileState::Addable(scan)
            ) if scan.warning.private_key
        )
    }

    /// Whether the file can be added with values encryption: it offers a variable without an open
    /// end.
    pub(crate) fn values_choosable(&self) -> bool {
        matches!(&self.row.state, FileState::Addable(scan) if scan.variables.choosable())
    }

    /// Takes over from `before`, the item at the same path in the list before a refresh: its mark
    /// while the file is still tracked or still addable and, while it stays addable, its
    /// encryption. A values encryption is kept only while the file still offers each of its
    /// variables without an open end; otherwise the file gets file encryption. Returns the variables
    /// the file now offers when the values encryption of a marked file was replaced.
    fn carry_over(&mut self, before: &Item) -> Option<Variables> {
        let (tracked, addable) = match (&before.row.state, &self.row.state) {
            (FileState::Tracked { .. }, FileState::Tracked { .. }) => (true, false),
            (FileState::Addable(_), FileState::Addable(_)) => (false, true),
            _ => (false, false),
        };
        self.marked = before.marked && (tracked || addable);
        if !addable {
            return None;
        }
        self.encryption = before.encryption.clone();
        if self.values_offered() {
            return None;
        }
        self.encryption = Encryption::File;
        match &self.row.state {
            FileState::Addable(scan) if self.marked => Some(scan.variables.clone()),
            _ => None,
        }
    }

    /// Whether the file offers each variable of its values encryption without an open end; `true`
    /// under any other encryption.
    fn values_offered(&self) -> bool {
        let Encryption::Values(secrets) = &self.encryption else {
            return true;
        };
        let offered = self.offered_variables().unwrap_or_default();
        secrets.identifiers().iter().all(|name| {
            offered
                .iter()
                .any(|variable| variable.name == *name && variable.open_end.is_none())
        })
    }

    /// The suggested variables whose values stay not encrypted when the file is added with values
    /// encryption, in the order of the file. Empty under any other encryption.
    pub(crate) fn unencrypted_secrets(&self) -> Vec<&str> {
        let (Encryption::Values(secrets), Some(variables)) =
            (&self.encryption, self.offered_variables())
        else {
            return Vec::new();
        };
        unencrypted_secrets(variables, secrets)
    }

    /// The commented-out values to warn about when the file is added with values encryption, without
    /// the names of [`Self::unencrypted_secrets`]. Empty under any other encryption.
    pub(crate) fn commented_secrets(&self) -> Commented {
        match (&self.encryption, &self.row.state) {
            (Encryption::Values(secrets), FileState::Addable(scan)) => scan
                .commented
                .to_warn_about(&secrets.identifiers(), &self.unencrypted_secrets()),
            _ => Commented::default(),
        }
    }
}

/// The names of the suggested `variables` that `secrets` does not encrypt, in the order of
/// `variables`.
pub(crate) fn unencrypted_secrets<'a>(
    variables: &'a [Variable],
    secrets: &Secrets,
) -> Vec<&'a str> {
    let chosen = secrets.identifiers();
    variables
        .iter()
        .filter(|variable| variable.suggested && !chosen.contains(&variable.name.as_str()))
        .map(|variable| variable.name.as_str())
        .collect()
}

/// One line of the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ListLine {
    /// The heading of a group, above its first file.
    Group(Group),
    /// The item at this index.
    Item(usize),
    /// An empty line above the add-path line.
    Gap,
    /// The line that opens the path field.
    AddPath,
}

#[derive(Debug)]
pub(crate) struct FileList {
    items: Vec<Item>,
    /// An index of `items`, or `items.len()` for the add-path line.
    cursor: usize,
    /// The field a path is being typed in.
    path_field: Option<TextInput>,
    /// The panel shown in place of the list's lines.
    panel: Option<Panel>,
    /// Paths typed in that the list shows too.
    typed_paths: Vec<HomePath>,
    /// The first line shown when [`LIST_LINES`] lines show.
    top: usize,
}

impl FileList {
    pub(crate) fn new(rows: Vec<FileRow>) -> Self {
        Self {
            items: rows.into_iter().map(Item::from).collect(),
            cursor: 0,
            path_field: None,
            panel: None,
            typed_paths: Vec::new(),
            top: 0,
        }
    }

    /// The panel shown in place of the list's lines.
    pub(crate) fn panel(&self) -> Option<&Panel> {
        self.panel.as_ref()
    }

    /// Opens the encryption menu of the file under the cursor, on its current encryption, when it
    /// is marked to be added, or when it is [`Item::convertible`] and no file is marked.
    pub(crate) fn open_encryption_menu(&mut self) {
        let any_marked = self.any_marked();
        if let Some(item) = self
            .current()
            .filter(|item| item.adding() || (item.convertible() && !any_marked))
        {
            self.panel = Some(Panel::Encryption(EncryptionChoice::of(&item.encryption)));
        }
    }

    /// Whether the cursor is on an [`Item::convertible`] file.
    pub(crate) fn on_convertible(&self) -> bool {
        self.current().is_some_and(Item::convertible)
    }

    /// The item under the cursor; `None` on the add-path line.
    pub(crate) fn current(&self) -> Option<&Item> {
        self.items.get(self.cursor)
    }

    /// Opens `picker` for the item under the cursor.
    pub(crate) fn open_value_picker(&mut self, picker: ValuePicker) {
        self.panel = Some(Panel::Values(picker));
    }

    /// Goes back from the value picker to the encryption menu, on values encryption, or from the
    /// menu to the list. The encryption stays.
    pub(crate) fn panel_back(&mut self) {
        self.panel = match self.panel.take() {
            Some(Panel::Values(_)) => Some(Panel::Encryption(EncryptionChoice::Values)),
            Some(Panel::Encryption(_)) | None => None,
        };
    }

    /// Whether the encryption menu of the item under the cursor offers values encryption.
    fn values_in_menu(&self) -> bool {
        self.current().is_some_and(Item::values_in_menu)
    }

    /// Moves the cursor of the panel up a line, skipping the values row of the encryption menu
    /// when values encryption cannot be chosen.
    pub(crate) fn panel_up(&mut self) {
        let values = self.values_in_menu();
        match &mut self.panel {
            Some(Panel::Encryption(cursor)) => *cursor = cursor.above(values),
            Some(Panel::Values(picker)) => picker.move_up(),
            None => {}
        }
    }

    /// Moves the cursor of the panel down a line, like [`FileList::panel_up`].
    pub(crate) fn panel_down(&mut self) {
        let values = self.values_in_menu();
        match &mut self.panel {
            Some(Panel::Encryption(cursor)) => *cursor = cursor.below(values),
            Some(Panel::Values(picker)) => picker.move_down(),
            None => {}
        }
    }

    /// Checks or unchecks the variable under the cursor of the value picker.
    pub(crate) fn panel_mark(&mut self) {
        if let Some(Panel::Values(picker)) = &mut self.panel {
            picker.toggle();
        }
    }

    /// Chooses what is under the cursor of the panel: an encryption of the menu, or the checked
    /// variables of the value picker of a file to add. For a tracked file the menu closes, and
    /// the file's id with the choice is returned for the app to read the file.
    pub(crate) fn panel_choose(&mut self) -> Option<(EntryId, EncryptionChoice)> {
        match self.panel {
            Some(Panel::Encryption(choice)) => {
                self.panel = None;
                self.choose_encryption(choice)
            }
            Some(Panel::Values(_)) => {
                self.choose_values_to_add();
                None
            }
            None => None,
        }
    }

    /// The id of the tracked item under the cursor with `choice`; for an item to add, sets its
    /// encryption to `choice`, or opens the value picker for values encryption.
    fn choose_encryption(
        &mut self,
        choice: EncryptionChoice,
    ) -> Option<(EntryId, EncryptionChoice)> {
        let item = self.current()?;
        let Some(id) = item.tracked_id() else {
            self.choose_encryption_to_add(choice);
            return None;
        };
        Some((id, choice))
    }

    /// Sets the encryption the item under the cursor is added with to `choice`, or opens the value
    /// picker on its variables for values encryption.
    fn choose_encryption_to_add(&mut self, choice: EncryptionChoice) {
        let at = self.cursor;
        match choice {
            EncryptionChoice::File => self.set_encryption(at, Encryption::File),
            EncryptionChoice::None => self.set_encryption(at, Encryption::None),
            EncryptionChoice::Values => {
                let item = &self.items[at];
                if let FileState::Addable(scan) = &item.row.state {
                    self.panel =
                        ValuePicker::new(&scan.variables, &item.encryption).map(Panel::Values);
                }
            }
        }
    }

    /// Sets the encryption the item under the cursor is added with to the checked variables of the
    /// value picker, closing it, unless none is checked.
    fn choose_values_to_add(&mut self) {
        if let Some(secrets) = self.take_checked() {
            self.set_encryption(self.cursor, Encryption::Values(secrets));
        }
    }

    /// The values encryption of the checked variables of the value picker, closing it; `None`,
    /// with the picker still open, when none is checked or no picker is open.
    pub(crate) fn take_checked(&mut self) -> Option<Secrets> {
        let Some(Panel::Values(picker)) = &self.panel else {
            return None;
        };
        let secrets = picker.secrets()?;
        self.panel = None;
        Some(secrets)
    }

    /// Sets the encryption of the tracked item under the cursor, as shown and as its entry has it.
    pub(crate) fn set_tracked_encryption(&mut self, encryption: Encryption) {
        let Some(item) = self.items.get_mut(self.cursor) else {
            return;
        };
        if let FileState::Tracked {
            encryption: stored, ..
        } = &mut item.row.state
        {
            stored.clone_from(&encryption);
            item.encryption = encryption;
        }
    }

    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    /// An index of [`FileList::items`], or its length for the add-path line.
    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// The first line shown when [`LIST_LINES`] lines show.
    pub(crate) fn top(&self) -> usize {
        self.top
    }

    /// The field a path is being typed in.
    pub(crate) fn path_field(&self) -> Option<&TextInput> {
        self.path_field.as_ref()
    }

    /// Pastes `text` into the path field, when it is open. A whole path, one that starts with `~/`
    /// or `/`, replaces the `~/` of a field that holds nothing else.
    pub(crate) fn paste_path(&mut self, text: &str) -> Option<Pasted> {
        let field = self.path_field.as_mut()?;
        let path = text.trim_start_matches(char::is_control);
        if field.text() == "~/" && (path.starts_with("~/") || path.starts_with('/')) {
            *field = TextInput::default();
        }
        Some(field.paste(text))
    }

    /// Paths typed in that the list shows too.
    pub(crate) fn typed_paths(&self) -> &[HomePath] {
        &self.typed_paths
    }

    /// Opens the path field with `~/` typed in.
    pub(crate) fn open_path_field(&mut self) {
        self.path_field = Some(TextInput::new("~/"));
    }

    /// Closes the path field, returning it.
    pub(crate) fn take_path_field(&mut self) -> Option<TextInput> {
        self.path_field.take()
    }

    /// Opens the path field again with `field`.
    pub(crate) fn restore_path_field(&mut self, field: TextInput) {
        self.path_field = Some(field);
    }

    pub(crate) fn add_typed_path(&mut self, path: HomePath) {
        self.typed_paths.push(path);
    }

    pub(crate) fn forget_typed_path(&mut self, path: &HomePath) {
        self.typed_paths.retain(|typed| typed != path);
    }

    /// Marks the item at `at`.
    pub(crate) fn mark_at(&mut self, at: usize) {
        self.items[at].marked = true;
    }

    /// The index in `lines` of the first line to show with the cursor, and of the cursor's line.
    /// The first is the group heading when the cursor is on the first file of its group.
    pub(crate) fn cursor_lines(&self, lines: &[ListLine]) -> (usize, usize) {
        let at = lines
            .iter()
            .position(|line| match line {
                ListLine::Item(at) => *at == self.cursor,
                ListLine::AddPath => self.on_add_path(),
                ListLine::Group(_) | ListLine::Gap => false,
            })
            .unwrap_or(0);
        let heading = at
            .checked_sub(1)
            .filter(|&above| matches!(lines[above], ListLine::Group(_)));
        (heading.unwrap_or(at), at)
    }

    /// Moves [`FileList::top`] the least that shows the cursor in [`LIST_LINES`] lines.
    fn scroll(&mut self) {
        let lines = self.lines();
        let (first, at) = self.cursor_lines(&lines);
        self.top = window(self.top, first, at, usize::from(LIST_LINES));
    }

    /// Puts the cursor on the item at `at`, or on the add-path line when `at` is the number of
    /// items.
    pub(crate) fn point_at(&mut self, at: usize) {
        self.cursor = at;
        self.scroll();
    }

    /// Replaces the files with `rows`, keeping the cursor on the same path and carrying each file
    /// at a path of the old list over as [`Item::carry_over`] does. A tracked file keeps the
    /// encryption of its entry. A panel is kept only as [`FileList::keeps_panel`] says. Returns the
    /// path and the variables now read of each marked addable file whose values encryption was
    /// replaced.
    pub(crate) fn refresh(&mut self, rows: Vec<FileRow>) -> Vec<(HomePath, Variables)> {
        let old_cursor = self.cursor;
        let at = self.current().map(|item| item.row.path.clone());
        let old = std::mem::take(&mut self.items);
        let mut reset = Vec::new();
        self.items = rows
            .into_iter()
            .map(|row| {
                let mut item = Item::from(row);
                if let Some(before) = old.iter().find(|o| o.row.path == item.row.path)
                    && let Some(variables) = item.carry_over(before)
                {
                    reset.push((item.row.path.clone(), variables));
                }
                item
            })
            .collect();
        self.cursor = at
            .and_then(|path| self.position(&path))
            .unwrap_or(self.items.len());
        if !self.keeps_panel(old.get(old_cursor)) {
            self.panel = None;
        }
        self.scroll();
        reset
    }

    /// Whether the panel stays open after a refresh, given `before`, the item under the cursor
    /// before it: the cursor is on the same path, the file is still marked to be added, and it
    /// offers the same variables, or is still not a dotenv file.
    fn keeps_panel(&self, before: Option<&Item>) -> bool {
        before.is_some_and(|before| {
            self.current().is_some_and(|item| {
                item.row.path == before.row.path
                    && item.adding()
                    && item.offered_variables() == before.offered_variables()
            })
        })
    }

    /// The index of the item at `path`, ignoring ASCII case.
    pub(crate) fn position(&self, path: &HomePath) -> Option<usize> {
        self.items
            .iter()
            .position(|item| item.row.path.folded() == path.folded())
    }

    /// Every line, with a heading above the first file of each group, and the add-path line after
    /// an empty line.
    pub(crate) fn lines(&self) -> Vec<ListLine> {
        let mut lines = Vec::new();
        let mut group = None;
        for (at, item) in self.items.iter().enumerate() {
            if group != Some(item.row.group) {
                group = Some(item.row.group);
                lines.push(ListLine::Group(item.row.group));
            }
            lines.push(ListLine::Item(at));
        }
        lines.push(ListLine::Gap);
        lines.push(ListLine::AddPath);
        lines
    }

    pub(crate) fn on_add_path(&self) -> bool {
        self.cursor == self.items.len()
    }

    /// Moves the cursor up a line, stopping at the first file.
    pub(crate) fn move_up(&mut self) {
        self.point_at(self.cursor.saturating_sub(1));
    }

    /// Moves the cursor down a line, stopping at the add-path line.
    pub(crate) fn move_down(&mut self) {
        self.point_at((self.cursor + 1).min(self.items.len()));
    }

    pub(crate) fn move_to_first(&mut self) {
        self.point_at(0);
    }

    /// Moves the cursor to the add-path line.
    pub(crate) fn move_to_last(&mut self) {
        self.point_at(self.items.len());
    }

    /// Marks or unmarks the file under the cursor when it can be marked.
    pub(crate) fn toggle_mark(&mut self) {
        if let Some(item) = self
            .items
            .get_mut(self.cursor)
            .filter(|item| item.markable())
        {
            item.marked = !item.marked;
        }
    }

    /// Sets the encryption the item at `at` is added with.
    pub(crate) fn set_encryption(&mut self, at: usize, encryption: Encryption) {
        self.items[at].encryption = encryption;
    }

    pub(crate) fn any_marked(&self) -> bool {
        self.items.iter().any(|item| item.marked)
    }

    /// The marked files: tracked ones to stop tracking, the others to add.
    pub(crate) fn changes(&self) -> Changes {
        let mut changes = Changes::default();
        for item in &self.items {
            match &item.row.state {
                FileState::Tracked { id, .. } if item.marked => changes.untrack.push(*id),
                FileState::Addable(_) if item.marked => changes.add.push(NewFile {
                    path: item.row.path.clone(),
                    encryption: item.encryption.clone(),
                }),
                _ => {}
            }
        }
        changes
    }
}

impl From<FileRow> for Item {
    fn from(row: FileRow) -> Self {
        let encryption = match &row.state {
            FileState::Tracked { encryption, .. } => encryption.clone(),
            _ => Encryption::File,
        };
        Self {
            row,
            marked: false,
            encryption,
        }
    }
}

/// The first of `visible` lines to show: `top`, moved the least that shows lines `first` to `last`,
/// or `last` alone when they do not fit.
pub(crate) fn window(top: usize, first: usize, last: usize, visible: usize) -> usize {
    top.min(first).max((last + 1).saturating_sub(visible))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::testing::{
        addable, dotenv, env_file, file_row, file_rows, numbered_dotenv, path, private_key_dotenv,
        values as secrets,
    };

    fn list() -> FileList {
        FileList::new(file_rows())
    }

    /// `n` files that can be added, all in one group.
    fn many(n: usize) -> FileList {
        FileList::new(
            (0..n)
                .map(|at| file_row(&format!(".f{at:02}"), Group::Other, addable(&[])))
                .collect(),
        )
    }

    #[test]
    fn groups_head_their_first_file_and_the_add_path_line_ends_the_list() {
        assert_eq!(
            list().lines(),
            [
                ListLine::Group(Group::Shell),
                ListLine::Item(0),
                ListLine::Group(Group::Git),
                ListLine::Item(1),
                ListLine::Group(Group::Other),
                ListLine::Item(2),
                ListLine::Gap,
                ListLine::AddPath,
            ]
        );
    }

    /// Chooses Not encrypted in the encryption menu of the file under the cursor.
    fn choose_none(list: &mut FileList) {
        list.open_encryption_menu();
        list.panel_down();
        list.panel_down();
        list.panel_choose();
    }

    /// What [`FileList::refresh`] returns when it replaces no values encryption.
    fn no_reset() -> Vec<(HomePath, Variables)> {
        Vec::new()
    }

    /// `~/.env` of [`env_file`], marked, with the cursor on it.
    fn env_list() -> FileList {
        let mut list = FileList::new(vec![file_row(".env", Group::Other, env_file())]);
        list.toggle_mark();
        list
    }

    fn menu_cursor(list: &FileList) -> Option<EncryptionChoice> {
        match list.panel {
            Some(Panel::Encryption(cursor)) => Some(cursor),
            _ => None,
        }
    }

    fn picker(list: &FileList) -> &ValuePicker {
        match &list.panel {
            Some(Panel::Values(picker)) => picker,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_tracked_and_addable_files_are_marked_and_offer_the_encryption_menu() {
        let mut list = list();
        list.open_encryption_menu();
        assert_eq!(
            menu_cursor(&list),
            Some(EncryptionChoice::File),
            "a tracked row that is not marked"
        );
        list.panel_back();
        list.toggle_mark();
        list.open_encryption_menu();
        assert!(
            list.panel.is_none(),
            "a tracked row marked to stop tracking"
        );
        assert!(list.items[0].untracking());
        assert_eq!(list.items[0].encryption, Encryption::File);
        list.move_down();
        list.open_encryption_menu();
        assert!(list.panel.is_none(), "an addable row that is not marked");
        list.toggle_mark();
        choose_none(&mut list);
        assert!(list.panel.is_none());
        list.move_down();
        list.toggle_mark();
        assert!(!list.items[2].marked);
        let changes = list.changes();
        assert_eq!(changes.untrack.len(), 1);
        assert_eq!(changes.add[0].encryption, Encryption::None);
        list.move_down();
        list.move_down();
        assert!(list.on_add_path());
        list.move_to_first();
        assert_eq!(list.cursor, 0);
    }

    #[test]
    fn refreshing_keeps_marks_and_the_cursor_by_path() {
        let mut list = list();
        list.move_down();
        list.toggle_mark();
        choose_none(&mut list);
        let rows = vec![
            file_row(".gitconfig", Group::Git, addable(&[])),
            file_row(".a", Group::Other, addable(&[])),
        ];
        assert_eq!(list.refresh(rows), no_reset());
        assert!(list.items[0].adding());
        assert_eq!(list.items[0].encryption, Encryption::None);
        assert_eq!(list.cursor, 0);
        assert_eq!(list.position(&"~/.A".parse().unwrap()), Some(1));
    }

    #[test]
    fn refreshing_drops_a_mark_whose_file_is_no_longer_tracked() {
        let mut list = list();
        list.toggle_mark();
        assert!(list.items[0].untracking());
        list.refresh(vec![file_row(".zshrc", Group::Shell, addable(&[]))]);
        assert!(!list.items[0].marked);
        assert!(!list.items[0].adding());
    }

    #[test]
    fn the_menu_opens_on_the_current_choice_and_closes_on_a_choice() {
        let mut list = env_list();
        list.open_encryption_menu();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::File));
        list.panel_up();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::File), "the top");
        list.panel_down();
        list.panel_down();
        list.panel_down();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::None), "the end");
        list.panel_choose();
        assert!(list.panel.is_none());
        assert_eq!(list.items[0].encryption, Encryption::None);
        list.open_encryption_menu();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::None));
        list.panel_up();
        list.panel_up();
        list.panel_choose();
        assert_eq!(list.items[0].encryption, Encryption::File);

        list.set_encryption(0, secrets(&["PORT"]));
        list.open_encryption_menu();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::Values));
        list.panel_back();
        assert!(list.panel.is_none());
        assert_eq!(list.items[0].encryption, secrets(&["PORT"]), "Esc keeps it");
    }

    #[test]
    fn the_cursor_skips_values_when_they_cannot_be_chosen() {
        let cases = [
            addable(&["token"]),
            dotenv(&[("NOTE", true, true)]),
            FileState::Addable(Scan::of(b"\xff\n")),
            FileState::Addable(Scan::of(b"A=1\nnot dotenv\n")),
        ];
        for state in cases {
            let mut list = FileList::new(vec![file_row(".a", Group::Other, state)]);
            list.toggle_mark();
            assert!(!list.items[0].values_choosable());
            list.open_encryption_menu();
            list.panel_down();
            assert_eq!(menu_cursor(&list), Some(EncryptionChoice::None));
            list.panel_up();
            assert_eq!(menu_cursor(&list), Some(EncryptionChoice::File));
        }
        let mut list = env_list();
        list.open_encryption_menu();
        list.panel_down();
        assert_eq!(menu_cursor(&list), Some(EncryptionChoice::Values));
    }

    #[test]
    fn the_picker_checks_the_suggested_names_and_needs_one_checked() {
        let mut list = env_list();
        list.open_encryption_menu();
        list.panel_down();
        list.panel_choose();
        assert_eq!(picker(&list).checked(), [false, true, true, false]);
        assert_eq!(list.items[0].encryption, Encryption::File);
        list.panel_mark();
        list.panel_down();
        list.panel_mark();
        list.panel_down();
        list.panel_mark();
        list.panel_down();
        list.panel_mark();
        assert_eq!(
            picker(&list).checked(),
            [true, false, false, false],
            "an unclosed quote cannot be checked"
        );
        list.panel_down();
        assert_eq!(picker(&list).cursor(), 3, "the end");
        list.panel_up();
        list.panel_up();
        list.panel_up();
        list.panel_up();
        list.panel_mark();
        assert!(!picker(&list).any_checked());
        list.panel_choose();
        assert!(!picker(&list).any_checked(), "Enter does nothing");
        list.panel_down();
        list.panel_mark();
        list.panel_choose();
        assert!(list.panel.is_none());
        assert_eq!(list.items[0].encryption, secrets(&["API_TOKEN"]));
        assert_eq!(list.items[0].unencrypted_secrets(), ["DB_URL"]);

        list.open_encryption_menu();
        list.panel_choose();
        assert_eq!(
            picker(&list).checked(),
            [false, true, false, false],
            "the current secrets"
        );
        list.panel_mark();
        list.panel_back();
        assert_eq!(
            menu_cursor(&list),
            Some(EncryptionChoice::Values),
            "Esc goes back to the menu"
        );
        assert_eq!(list.items[0].encryption, secrets(&["API_TOKEN"]), "Esc");
        list.panel_choose();
        assert_eq!(
            picker(&list).checked(),
            [false, true, false, false],
            "the marks made before Esc are dropped"
        );
    }

    #[test]
    fn the_menu_steps_over_values_only_when_they_cannot_be_chosen() {
        use EncryptionChoice::{File, None, Values};
        for (from, values, to) in [
            (File, true, Values),
            (File, false, None),
            (Values, true, None),
            (None, true, None),
        ] {
            assert_eq!(from.below(values), to, "below {from:?} {values}");
        }
        for (from, values, to) in [
            (None, true, Values),
            (None, false, File),
            (Values, true, File),
            (File, false, File),
        ] {
            assert_eq!(from.above(values), to, "above {from:?} {values}");
        }
    }

    #[test]
    fn the_picker_scrolls_to_keep_the_cursor_shown() {
        let mut list = FileList::new(vec![file_row(".env", Group::Other, numbered_dotenv(20))]);
        list.toggle_mark();
        list.open_encryption_menu();
        list.panel_down();
        list.panel_choose();
        for _ in 0..PICKER_LINES {
            list.panel_down();
        }
        assert_eq!(picker(&list).top(), 1);
        list.panel_up();
        assert_eq!(picker(&list).top(), 1, "the cursor moves, not the list");
        for _ in 0..PICKER_LINES {
            list.panel_up();
        }
        assert_eq!(picker(&list).top(), 0);
    }

    #[test]
    fn refreshing_keeps_values_only_while_their_names_are_offered() {
        let mut list = env_list();
        list.set_encryption(0, secrets(&["API_TOKEN"]));
        let same = || vec![file_row(".env", Group::Other, env_file())];
        assert_eq!(list.refresh(same()), no_reset());
        assert_eq!(list.items[0].encryption, secrets(&["API_TOKEN"]));

        let quoted = dotenv(&[("API_TOKEN", true, true)]);
        let reset = list.refresh(vec![file_row(".env", Group::Other, quoted.clone())]);
        let FileState::Addable(scan) = quoted else {
            unreachable!("a dotenv file is addable")
        };
        assert_eq!(reset, [(path("~/.env"), scan.variables)]);
        assert_eq!(list.items[0].encryption, Encryption::File);

        list.set_encryption(0, secrets(&["API_TOKEN"]));
        list.toggle_mark();
        let gone = dotenv(&[("PORT", false, false)]);
        let reset = list.refresh(vec![file_row(".env", Group::Other, gone)]);
        assert_eq!(reset, no_reset(), "not marked");
        assert_eq!(list.items[0].encryption, Encryption::File);
    }

    #[test]
    fn refreshing_keeps_the_values_encryption_of_a_tracked_file() {
        let tracked = || {
            vec![file_row(
                ".env",
                Group::Other,
                FileState::Tracked {
                    id: "000000000003".parse().unwrap(),
                    encryption: secrets(&["API_TOKEN"]),
                },
            )]
        };
        let mut list = FileList::new(tracked());
        for marked in [false, true] {
            assert_eq!(list.items[0].marked, marked);
            assert_eq!(list.refresh(tracked()), no_reset());
            assert_eq!(list.items[0].encryption, secrets(&["API_TOKEN"]));
            assert_eq!(list.items[0].marked, marked);
            list.toggle_mark();
        }
    }

    #[test]
    fn a_private_key_is_left_not_encrypted_only_by_values() {
        let state = private_key_dotenv(&[("KEY", false, false)]);
        let mut list = FileList::new(vec![file_row(".env", Group::Other, state)]);
        assert!(!list.items[0].private_key_unencrypted());
        list.set_encryption(0, secrets(&["KEY"]));
        assert!(list.items[0].private_key_unencrypted());
        assert_eq!(list.items[0].unencrypted_secrets(), Vec::<&str>::new());
    }

    #[test]
    fn refreshing_closes_a_panel_whose_file_is_gone_or_changed() {
        let mut list = list();
        list.move_down();
        list.toggle_mark();
        list.open_encryption_menu();
        list.refresh(file_rows());
        assert!(
            matches!(list.panel, Some(Panel::Encryption(_))),
            "{:?}",
            list.panel
        );
        assert_eq!(list.cursor, 1);
        list.refresh(vec![file_row(".gitconfig", Group::Git, addable(&[]))]);
        assert!(
            matches!(list.panel, Some(Panel::Encryption(_))),
            "the row moved"
        );
        assert_eq!(list.cursor, 0, "the cursor moved with it");
        list.refresh(vec![file_row(".zshrc", Group::Shell, addable(&[]))]);
        assert!(list.panel.is_none(), "the row is gone");

        let mut list = env_list();
        list.open_encryption_menu();
        list.panel_down();
        list.panel_choose();
        list.panel_down();
        list.panel_mark();
        list.refresh(vec![file_row(".env", Group::Other, env_file())]);
        assert_eq!(picker(&list).cursor(), 1);
        assert_eq!(list.cursor, 0);
        list.refresh(vec![
            file_row(".a", Group::Other, addable(&[])),
            file_row(".env", Group::Other, env_file()),
        ]);
        assert_eq!(list.cursor, 1, "the row moved");
        assert_eq!(picker(&list).cursor(), 1, "the cursor stays");
        assert_eq!(
            picker(&list).checked(),
            [false, false, true, false],
            "the marks stay"
        );
        list.panel_choose();
        assert_eq!(list.items[1].encryption, secrets(&["DB_URL"]));
        assert_eq!(list.items[0].encryption, Encryption::File);

        assert_eq!(list.cursor, 1, "the list cursor stays on ~/.env");
        list.open_encryption_menu();
        list.panel_choose();
        let other = dotenv(&[("PORT", false, false)]);
        list.refresh(vec![file_row(".env", Group::Other, other)]);
        assert!(list.panel.is_none(), "the variables changed");
    }

    #[test]
    fn the_window_moves_the_least_that_shows_the_cursor() {
        assert_eq!(window(0, 20, 21, 12), 10);
        assert_eq!(window(10, 19, 20, 12), 10);
        assert_eq!(window(10, 2, 3, 12), 2);
        assert_eq!(window(5, 3, 3, 1), 3);
        assert_eq!(
            window(0, 3, 4, 1),
            4,
            "the cursor alone when both do not fit"
        );
    }

    #[test]
    fn the_list_scrolls_only_when_the_cursor_would_leave_it() {
        let mut list = many(20);
        list.move_to_last();
        assert_eq!(list.top, 11);
        list.move_up();
        assert_eq!(list.top, 11, "the cursor moves, not the list");
        list.move_to_first();
        assert_eq!(list.top, 0, "the group heading shows with the first file");
    }
}

//! The Files list: the files kumo offers and tracks, which of them are marked, and where the
//! cursor is.

use crate::data::entry::Encryption;
use crate::fs::home::HomePath;
use crate::ops::files::{Changes, FileRow, FileState, Group, NewFile};
use crate::tui::input::TextInput;

/// Lines of the list the Files screen shows at most, with the add-path line.
pub(crate) const LIST_LINES: u16 = 12;

/// One file of the list.
#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) row: FileRow,
    /// Marked to stop tracking a tracked file, or to add any other file.
    pub(crate) marked: bool,
    /// Added without encryption when marked.
    pub(crate) unencrypted: bool,
}

impl Item {
    /// Whether the file can be marked: a tracked file, or one that can be added.
    pub(crate) fn markable(&self) -> bool {
        matches!(
            self.row.state,
            FileState::Tracked { .. } | FileState::Addable { .. }
        )
    }

    /// Whether the file is marked to be added.
    pub(crate) fn adding(&self) -> bool {
        self.marked && matches!(self.row.state, FileState::Addable { .. })
    }

    /// Whether the file is marked to stop tracking it.
    pub(crate) fn untracking(&self) -> bool {
        self.marked && matches!(self.row.state, FileState::Tracked { .. })
    }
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
            typed_paths: Vec::new(),
            top: 0,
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

    /// Replaces the files with `rows`, keeping the encryption chosen for each path, its mark while
    /// it is still tracked or still addable, and the cursor on the same path.
    pub(crate) fn refresh(&mut self, rows: Vec<FileRow>) {
        let at = self
            .items
            .get(self.cursor)
            .map(|item| item.row.path.clone());
        let old = std::mem::take(&mut self.items);
        self.items = rows
            .into_iter()
            .map(|row| {
                let mut item = Item::from(row);
                if let Some(before) = old.iter().find(|o| o.row.path == item.row.path) {
                    item.marked = before.marked
                        && matches!(
                            (&before.row.state, &item.row.state),
                            (FileState::Tracked { .. }, FileState::Tracked { .. })
                                | (FileState::Addable { .. }, FileState::Addable { .. })
                        );
                    item.unencrypted = before.unencrypted;
                }
                item
            })
            .collect();
        self.cursor = at
            .and_then(|path| self.position(&path))
            .unwrap_or(self.items.len());
        self.scroll();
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

    /// Switches encryption for the file under the cursor when it is marked to be added.
    pub(crate) fn toggle_encryption(&mut self) {
        if let Some(item) = self.items.get_mut(self.cursor).filter(|item| item.adding()) {
            item.unencrypted = !item.unencrypted;
        }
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
                FileState::Addable { .. } if item.marked => changes.add.push(NewFile {
                    path: item.row.path.clone(),
                    encryption: if item.unencrypted {
                        Encryption::None
                    } else {
                        Encryption::File
                    },
                }),
                _ => {}
            }
        }
        changes
    }
}

impl From<FileRow> for Item {
    fn from(row: FileRow) -> Self {
        Self {
            row,
            marked: false,
            unencrypted: false,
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
    use crate::tui::testing::{addable, file_row, file_rows};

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

    #[test]
    fn only_tracked_and_addable_files_are_marked_and_only_additions_change_encryption() {
        let mut list = list();
        list.toggle_encryption();
        list.toggle_mark();
        list.toggle_encryption();
        assert!(list.items[0].untracking());
        assert!(!list.items[0].unencrypted);
        list.move_down();
        list.toggle_mark();
        list.toggle_encryption();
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
        list.toggle_encryption();
        let rows = vec![
            file_row(".gitconfig", Group::Git, addable(&[])),
            file_row(".a", Group::Other, addable(&[])),
        ];
        list.refresh(rows);
        assert!(list.items[0].adding() && list.items[0].unencrypted);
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

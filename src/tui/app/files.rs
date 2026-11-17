//! The Files list: the files kumo offers and tracks, which of them are marked, and where the
//! cursor is.

use crate::data::entry::Encryption;
use crate::fs::home::HomePath;
use crate::ops::files::{Changes, FileRow, FileState, Group, NewFile};
use crate::tui::input::TextInput;

/// Lines of the list the Files screen shows at most, with the custom path line.
pub(crate) const LIST_ROWS: u16 = 12;

/// One file of the list.
#[derive(Debug)]
pub(crate) struct Item {
    pub(crate) row: FileRow,
    /// Marked to stop tracking a tracked file, or to add any other file.
    pub(crate) marked: bool,
    /// Added without encryption when marked.
    pub(crate) plain: bool,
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
pub(crate) enum Line {
    /// The heading of a group, above its first file.
    Group(Group),
    /// The item at this index.
    Item(usize),
    /// An empty line above the custom path line.
    Gap,
    /// The line that opens the custom path field.
    Custom,
}

#[derive(Debug)]
pub(crate) struct FileList {
    pub(crate) items: Vec<Item>,
    /// An index of `items`, or `items.len()` for the custom path line.
    pub(crate) cursor: usize,
    /// The custom path being typed.
    pub(crate) field: Option<TextInput>,
    /// Paths typed in that the list shows too.
    pub(crate) extra: Vec<HomePath>,
    /// Whether the "Files" heading is noted.
    pub(crate) started: bool,
    /// The first line shown when [`LIST_ROWS`] lines show.
    pub(crate) top: usize,
}

impl FileList {
    pub(crate) fn new(rows: Vec<FileRow>) -> Self {
        Self {
            items: rows.into_iter().map(Item::from).collect(),
            cursor: 0,
            field: None,
            extra: Vec::new(),
            started: false,
            top: 0,
        }
    }

    /// The index in `lines` of the first line to show with the cursor, and of the cursor's line.
    /// The first is the group heading when the cursor is on the first file of its group.
    pub(crate) fn cursor_lines(&self, lines: &[Line]) -> (usize, usize) {
        let at = lines
            .iter()
            .position(|line| match line {
                Line::Item(at) => *at == self.cursor,
                Line::Custom => self.on_custom(),
                Line::Group(_) | Line::Gap => false,
            })
            .unwrap_or(0);
        let heading = at
            .checked_sub(1)
            .filter(|&above| matches!(lines[above], Line::Group(_)));
        (heading.unwrap_or(at), at)
    }

    /// Moves [`FileList::top`] the least that shows the cursor in [`LIST_ROWS`] lines.
    fn scroll(&mut self) {
        let lines = self.lines();
        let (first, at) = self.cursor_lines(&lines);
        self.top = window(self.top, first, at, usize::from(LIST_ROWS));
    }

    /// Puts the cursor on the item at `at`.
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
                    item.plain = before.plain;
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
            .position(|item| item.row.path.as_str().eq_ignore_ascii_case(path.as_str()))
    }

    /// Every line, with a heading above the first file of each group, and the custom path line
    /// after an empty line.
    pub(crate) fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::with_capacity(self.items.len() + 9);
        let mut group = None;
        for (at, item) in self.items.iter().enumerate() {
            if group != Some(item.row.group) {
                group = Some(item.row.group);
                lines.push(Line::Group(item.row.group));
            }
            lines.push(Line::Item(at));
        }
        lines.push(Line::Gap);
        lines.push(Line::Custom);
        lines
    }

    pub(crate) fn on_custom(&self) -> bool {
        self.cursor == self.items.len()
    }

    /// Moves the cursor `down` lines or up, stopping at the first file and the custom path line.
    pub(crate) fn move_by(&mut self, down: bool) {
        self.cursor = if down {
            (self.cursor + 1).min(self.items.len())
        } else {
            self.cursor.saturating_sub(1)
        };
        self.scroll();
    }

    pub(crate) fn move_to_end(&mut self, end: bool) {
        self.cursor = if end { self.items.len() } else { 0 };
        self.scroll();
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
    pub(crate) fn toggle_plain(&mut self) {
        if let Some(item) = self.items.get_mut(self.cursor).filter(|item| item.adding()) {
            item.plain = !item.plain;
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
                    encryption: if item.plain {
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
            plain: false,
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
    fn groups_head_their_first_file_and_the_custom_line_ends_the_list() {
        assert_eq!(
            list().lines(),
            [
                Line::Group(Group::Shell),
                Line::Item(0),
                Line::Group(Group::Git),
                Line::Item(1),
                Line::Group(Group::Other),
                Line::Item(2),
                Line::Gap,
                Line::Custom,
            ]
        );
    }

    #[test]
    fn only_tracked_and_addable_files_are_marked_and_only_additions_change_encryption() {
        let mut list = list();
        list.toggle_plain();
        list.toggle_mark();
        list.toggle_plain();
        assert!(list.items[0].untracking());
        assert!(!list.items[0].plain);
        list.move_by(true);
        list.toggle_mark();
        list.toggle_plain();
        list.move_by(true);
        list.toggle_mark();
        assert!(!list.items[2].marked);
        let changes = list.changes();
        assert_eq!(changes.untrack.len(), 1);
        assert_eq!(changes.add[0].encryption, Encryption::None);
        list.move_by(true);
        list.move_by(true);
        assert!(list.on_custom());
        list.move_to_end(false);
        assert_eq!(list.cursor, 0);
    }

    #[test]
    fn refreshing_keeps_marks_and_the_cursor_by_path() {
        let mut list = list();
        list.move_by(true);
        list.toggle_mark();
        list.toggle_plain();
        let rows = vec![
            file_row(".gitconfig", Group::Git, addable(&[])),
            file_row(".a", Group::Other, addable(&[])),
        ];
        list.refresh(rows);
        assert!(list.items[0].adding() && list.items[0].plain);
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
        list.move_to_end(true);
        assert_eq!(list.top, 11);
        list.move_by(false);
        assert_eq!(list.top, 11, "the cursor moves, not the list");
        list.move_to_end(false);
        assert_eq!(list.top, 0, "the group heading shows with the first file");
    }
}

//! Drawing the live area, and moving it when the terminal is resized. The notes above it stay,
//! except where [`follow_resize`] says otherwise.

use std::thread;
use std::time::{Duration, SystemTime};

use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Size};

use crate::tui::app::App;
use crate::tui::theme::Theme;
use crate::tui::view::{clear_from, draw, offset, start_live_rows, symbol_cells};

/// How often the size is checked while the terminal is being resized.
const SIZE_CHECK: Duration = Duration::from_millis(10);

/// How many checks in a row must find the same size before the live area is moved.
const SETTLED_CHECKS: u32 = 20;

/// A backend whose `size` is the one the live area was last laid out for. [`Terminal`] clears the
/// whole screen when that size gets narrower, so a running one is never told that the size has
/// changed.
///
/// `get_cursor_position` returns the position set last, and asks the terminal only while none has
/// been set. The cursor moves on when something is written, so set it again before reading it.
#[derive(Clone)]
pub(crate) struct HeldSize<B> {
    inner: B,
    size: Size,
    cursor: Option<Position>,
}

impl<B: Backend> HeldSize<B> {
    pub(crate) fn new(inner: B) -> Result<Self, B::Error> {
        let size = inner.size()?;
        Ok(Self {
            inner,
            size,
            cursor: None,
        })
    }
}

/// Passes every call to the inner backend, except `size` and reading a cursor position that was
/// set.
impl<B: Backend> Backend for HeldSize<B> {
    type Error = B::Error;

    fn size(&self) -> Result<Size, B::Error> {
        Ok(self.size)
    }

    fn draw<'a, I>(&mut self, content: I) -> Result<(), B::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> Result<(), B::Error> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> Result<(), B::Error> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> Result<(), B::Error> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> Result<Position, B::Error> {
        match self.cursor {
            Some(position) => Ok(position),
            None => self.inner.get_cursor_position(),
        }
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), B::Error> {
        let position = position.into();
        self.cursor = Some(position);
        self.inner.set_cursor_position(position)
    }

    fn clear(&mut self) -> Result<(), B::Error> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), B::Error> {
        self.inner.clear_region(clear_type)
    }

    fn window_size(&mut self) -> Result<WindowSize, B::Error> {
        self.inner.window_size()
    }

    fn flush(&mut self) -> Result<(), B::Error> {
        self.inner.flush()
    }
}

/// What [`draw_live`] left on the screen.
pub(crate) struct Shown {
    live: Buffer,
    /// On the top row of the live area when it is hidden.
    cursor: Position,
}

impl Shown {
    /// The rows between the top row of the live area and the cursor once the terminal has wrapped
    /// what was drawn at `width` columns.
    fn rows_above_cursor(&self, width: u16) -> u16 {
        let above: u16 = (self.live.area.top()..self.cursor.y)
            .map(|y| self.wrapped_rows(y, width))
            .sum();
        // A cursor just after a full row stays on that row.
        let own = self.cursor.x / width.max(1);
        above + own.min(self.wrapped_rows(self.cursor.y, width) - 1)
    }

    /// The top row of the live area once a terminal `height_before` rows high has become `size`, if
    /// what was on its last row is still on the last row. 0 when the top row is above the screen.
    fn top_from_bottom(&self, height_before: u16, size: Size) -> u16 {
        let live = self.live.area;
        let to_bottom = height_before.saturating_sub(live.top());
        let added: u16 = (live.top()..live.bottom())
            .map(|y| self.wrapped_rows(y, size.width) - 1)
            .sum();
        size.height.saturating_sub(to_bottom + added)
    }

    /// The rows that the drawn row `y` takes when it is wrapped at `width` columns, at least one.
    /// Counts one cell too few for each wide character that does not fit at the end of a row.
    fn wrapped_rows(&self, y: u16, width: u16) -> u16 {
        self.row_end(y).div_ceil(width.max(1)).max(1)
    }

    /// The column after the last cell drawn in row `y`, 0 when the live area has no such row.
    fn row_end(&self, y: u16) -> u16 {
        let area = self.live.area;
        (area.left()..area.right())
            .rev()
            .filter_map(|x| Some((x, self.live.cell((x, y))?)))
            .find(|(_, cell)| **cell != Cell::EMPTY)
            .map_or(0, |(x, cell)| offset(x, symbol_cells(cell.symbol())))
    }
}

/// Draws `app` in the live area, and puts a hidden cursor on its top row, where [`follow_resize`]
/// looks for it. `previous` is what the draw before left. Terminals wrap the spaces [`Terminal`]
/// writes over removed text as they wrap text, so the end of a row that got shorter is erased.
pub(crate) fn draw_live<B: Backend>(
    terminal: &mut Terminal<B>,
    previous: Option<&Shown>,
    app: &App,
    now: SystemTime,
    theme: &Theme,
) -> Result<Shown, B::Error> {
    let mut cursor = None;
    let live = terminal
        .draw(|frame| cursor = draw(frame, app, now, theme))?
        .buffer
        .clone();
    let area = live.area;
    let cursor = cursor.unwrap_or(area.as_position());
    let shown = Shown { live, cursor };
    if let Some(previous) = previous.filter(|previous| previous.live.area == area) {
        for y in area.top()..area.bottom() {
            let end = shown.row_end(y);
            if end < previous.row_end(y) {
                terminal.set_cursor_position((end, y))?;
                terminal
                    .backend_mut()
                    .clear_region(ClearType::UntilNewLine)?;
            }
        }
    }
    terminal.set_cursor_position(cursor)?;
    Ok(shown)
}

/// When the terminal has another size than the live area was laid out for, waits until the size
/// stays the same, clears from the top row of the live area down and starts a live area `rows` high
/// there. `shown` is what the last draw left; the terminal must have received it, and nothing else
/// may have been drawn since.
///
/// Terminals keep the cursor on its text when they wrap rows at a new width, so the cursor tells
/// where the live area went. `in_terminal_app` is whether this is Terminal.app, which moves the
/// cursor to the last row when the row it was on leaves the screen. In a terminal that cuts rows
/// instead of wrapping them, the rows of notes just above the live area are cleared, up to as many
/// as wrapping would have added above a visible cursor.
pub(crate) fn follow_resize<B: Backend + Clone>(
    terminal: &mut Terminal<HeldSize<B>>,
    shown: &Shown,
    rows: u16,
    in_terminal_app: bool,
) -> Result<(), B::Error> {
    let before = terminal.backend().size;
    if terminal.backend().inner.size()? == before {
        return Ok(());
    }
    let (size, cursor) = loop {
        let size = settled(|| terminal.backend().inner.size())?;
        let cursor = terminal.backend_mut().inner.get_cursor_position()?;
        // Otherwise the cursor may be where it was at another size.
        if terminal.backend().inner.size()? == size {
            break (size, cursor);
        }
    };
    // Rows are always drawn below the cursor, so it is on the last row only after such a move.
    let top = if in_terminal_app && cursor.y + 1 >= size.height {
        shown.top_from_bottom(before.height, size)
    } else {
        cursor.y.saturating_sub(shown.rows_above_cursor(size.width))
    };
    clear_from(terminal, Position::new(0, top))?;
    terminal.backend_mut().size = size;
    start_live_rows(terminal, rows)
}

/// The size that `read` returns, once [`SETTLED_CHECKS`] checks in a row have found it unchanged.
fn settled<E>(mut read: impl FnMut() -> Result<Size, E>) -> Result<Size, E> {
    let mut size = read()?;
    let mut unchanged = 0;
    while unchanged < SETTLED_CHECKS {
        thread::sleep(SIZE_CHECK);
        let now = read()?;
        if now == size {
            unchanged += 1;
        } else {
            size = now;
            unchanged = 0;
        }
    }
    Ok(size)
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use ratatui::backend::{CrosstermBackend, TestBackend};
    use ratatui::layout::Rect;
    use ratatui::style::Style;
    use ratatui::{TerminalOptions, Viewport};

    use super::*;
    use crate::tui::app::Note;
    use crate::tui::testing::on_menu;
    use crate::tui::theme;
    use crate::tui::view::tests::text;
    use crate::tui::view::{LIVE_ROWS, print_notes, set_live_rows};

    type TestTerminal = Terminal<HeldSize<TestBackend>>;

    /// A terminal of 80 columns and 20 rows with the note `n0` above the live area.
    fn terminal() -> TestTerminal {
        let options = TerminalOptions {
            viewport: Viewport::Inline(LIVE_ROWS),
        };
        let backend = HeldSize::new(TestBackend::new(80, 20)).unwrap();
        let mut terminal = Terminal::with_options(backend, options).unwrap();
        let note = Note::Info("n0".to_owned());
        print_notes(&mut terminal, &[note], &theme::DARK, LIVE_ROWS).unwrap();
        terminal
    }

    fn draw_menu(terminal: &mut TestTerminal) -> Shown {
        let menu = on_menu(None);
        draw_live(terminal, None, &menu, UNIX_EPOCH, &theme::DARK).unwrap()
    }

    /// What was drawn when the live area is `rows` from row 1 on.
    fn shown(rows: &[&str], cursor: (u16, u16)) -> Shown {
        let mut live = Buffer::with_lines(rows.iter().copied());
        live.area.y = 1;
        let cursor = cursor.into();
        Shown { live, cursor }
    }

    /// Makes the screen what a terminal 40 columns wide and `height` rows high shows after it has
    /// wrapped the rows.
    fn becomes(terminal: &mut TestTerminal, height: usize, rows: &[&str], cursor: (u16, u16)) {
        let mut lines: Vec<String> = rows.iter().map(|row| format!("{row:<40}")).collect();
        lines.resize(height, " ".repeat(40));
        let mut backend = TestBackend::with_lines(lines);
        backend.set_cursor_position(cursor).unwrap();
        terminal.backend_mut().inner = backend;
    }

    /// The rows of the screen that are not blank, and the top row and the width of the live area.
    fn left(terminal: &mut TestTerminal) -> (Vec<String>, u16, u16) {
        let area = terminal.get_frame().area();
        let mut rows = text(terminal.backend().inner.buffer());
        rows.retain(|row| !row.is_empty());
        (rows, area.y, area.width)
    }

    #[test]
    fn drawing_does_not_follow_the_real_size() {
        let mut terminal = terminal();
        terminal.backend_mut().inner.resize(40, 20);
        let before = terminal.backend().inner.buffer().clone();
        terminal.autoresize().unwrap();
        assert_eq!(terminal.backend().inner.buffer(), &before);
        assert_eq!(terminal.get_frame().area().width, 80);
    }

    #[test]
    fn a_running_terminal_is_not_asked_for_the_cursor() {
        let mut terminal = terminal();
        draw_menu(&mut terminal);
        // Any position read from the inner backend is this wrong one.
        let ask = |terminal: &mut TestTerminal| {
            let mut backend = terminal.backend().clone();
            backend.inner.set_cursor_position((0, 15)).unwrap();
            backend.get_cursor_position().unwrap()
        };
        set_live_rows(&mut terminal, LIVE_ROWS).unwrap();
        assert_eq!(ask(&mut terminal), Position::new(0, 1));
        let note = Note::Info("n1".to_owned());
        print_notes(&mut terminal, &[note], &theme::DARK, LIVE_ROWS).unwrap();
        assert_eq!(ask(&mut terminal), Position::new(0, 2));
    }

    #[test]
    fn the_end_of_a_row_that_got_shorter_is_erased() {
        let area = Rect::new(0, 0, 80, LIVE_ROWS);
        let menu = on_menu(None);
        let erased_with = |previous: &str| {
            let mut out = Vec::new();
            let options = TerminalOptions {
                viewport: Viewport::Fixed(area),
            };
            let mut terminal =
                Terminal::with_options(CrosstermBackend::new(&mut out), options).unwrap();
            let mut live = Buffer::empty(area);
            live.set_string(0, 2, previous, Style::new());
            let cursor = Position::ORIGIN;
            let previous = Some(&Shown { live, cursor });
            draw_live(&mut terminal, previous, &menu, UNIX_EPOCH, &theme::DARK).unwrap();
            drop(terminal);
            // The menu row is 46 columns wide.
            String::from_utf8(out)
                .unwrap()
                .contains("\u{1b}[3;47H\u{1b}[K")
        };
        assert!(erased_with(&"x".repeat(80)));
        assert!(!erased_with("x"));
    }

    #[test]
    fn an_unchanged_size_leaves_the_screen() {
        let mut terminal = terminal();
        let shown = draw_menu(&mut terminal);
        let before = terminal.backend().inner.buffer().clone();
        follow_resize(&mut terminal, &shown, LIVE_ROWS, true).unwrap();
        assert_eq!(terminal.backend().inner.buffer(), &before);
    }

    #[test]
    fn a_hidden_cursor_marks_the_top_row() {
        let mut terminal = terminal();
        let shown = draw_menu(&mut terminal);
        terminal.backend_mut().inner.assert_cursor_position((0, 1));
        let rule = "─".repeat(40);
        let rows = ["  n0", "", &rule, &rule, "menu"];
        becomes(&mut terminal, 20, &rows, (0, 1));
        follow_resize(&mut terminal, &shown, LIVE_ROWS, true).unwrap();
        assert_eq!(left(&mut terminal), (vec!["  n0".to_owned()], 1, 40));
    }

    /// The cursor is on the last row, which means a move only in Terminal.app.
    #[test]
    fn rows_wrapped_above_a_visible_cursor_are_cleared() {
        let mut terminal = terminal();
        let rule = "─".repeat(80);
        let shown = shown(&["", &rule, "Name › Mac", &rule], (10, 3));
        let half = "─".repeat(40);
        let rows = ["  n0", "", &half, &half, "Name › Mac"];
        becomes(&mut terminal, 5, &rows, (10, 4));
        follow_resize(&mut terminal, &shown, 4, false).unwrap();
        assert_eq!(left(&mut terminal), (vec!["  n0".to_owned()], 1, 40));
    }

    #[test]
    fn a_cursor_terminal_app_moved_to_the_last_row_is_not_followed() {
        let mut terminal = terminal();
        let rule = "─".repeat(80);
        let shown = shown(&["", &rule, "menu", &rule], (0, 1));
        let half = "─".repeat(40);
        let rows = ["  n0", "", &half, &half, "menu", &half, &half];
        // Two rows more from wrapping and two rows more on the screen keep `n0` on the first row.
        becomes(&mut terminal, 22, &rows, (0, 21));
        follow_resize(&mut terminal, &shown, LIVE_ROWS, true).unwrap();
        assert_eq!(left(&mut terminal), (vec!["  n0".to_owned()], 1, 40));
    }

    #[test]
    fn a_live_area_above_the_screen_starts_on_the_first_row() {
        let shown = shown(&["", "menu"], (0, 1));
        assert_eq!(shown.top_from_bottom(20, Size::new(40, 10)), 0);
    }

    #[test]
    fn rows_are_counted_as_the_terminal_wraps_them() {
        let mut shown = shown(&["", "가나다라", "abcdefgh"], (7, 3));
        assert_eq!(shown.wrapped_rows(1, 4), 1);
        assert_eq!(shown.wrapped_rows(2, 8), 1);
        assert_eq!(shown.wrapped_rows(2, 7), 2);
        assert_eq!(shown.wrapped_rows(3, 3), 3);
        assert_eq!(shown.rows_above_cursor(8), 2);
        assert_eq!(shown.rows_above_cursor(4), 1 + 2 + 1);
        shown.cursor.x = 8;
        assert_eq!(shown.rows_above_cursor(8), 2);
    }

    #[test]
    fn a_terminal_without_rows_is_followed() {
        let options = TerminalOptions {
            viewport: Viewport::Inline(LIVE_ROWS),
        };
        let backend = HeldSize::new(TestBackend::new(80, 0)).unwrap();
        let mut terminal = Terminal::with_options(backend, options).unwrap();
        let shown = draw_menu(&mut terminal);
        becomes(&mut terminal, 20, &[], (0, 0));
        follow_resize(&mut terminal, &shown, LIVE_ROWS, false).unwrap();
        assert_eq!(left(&mut terminal), (vec![], 0, 40));
    }

    /// The first size is found unchanged one time too few.
    #[test]
    fn a_size_is_settled_after_enough_unchanged_checks_in_a_row() {
        let mut reads = 0;
        let size = settled(|| {
            reads += 1;
            let width = if reads <= SETTLED_CHECKS { 80 } else { 60 };
            Ok::<_, ()>(Size::new(width, 20))
        })
        .unwrap();
        assert_eq!((size.width, reads), (60, 2 * SETTLED_CHECKS + 1));
    }
}

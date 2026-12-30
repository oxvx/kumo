//! Draws the live area at the bottom of the terminal from the [`App`] on every event, and prints
//! finished [`Note`](super::app::Note)s above it, where they stay in the terminal's scrollback.

mod ask;
mod busy;
mod files;
mod menu;
mod notes;
mod resize;
mod settings;
mod setup;

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::backend::{Backend, ClearType};
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};

pub(crate) use notes::print_notes;
pub(crate) use resize::{HeldSize, draw_live, follow_resize};

use crate::tui::app::{App, FileList, LIST_LINES, Screen};
use crate::tui::input::TextInput;
use crate::tui::theme::Theme;
use crate::tui::wording::{THEMES, count};
use crate::tui::worker::StatusRead;
use crate::update::VERSION;

/// Rows a [`Page`] can show besides its rule: its rows and its description together.
const PAGE_ROWS: u16 = 2;

/// Rows of the live area: a blank row, a rule, a [`Page`] with its rule, the keys, the status and a
/// blank row.
pub(crate) const LIVE_ROWS: u16 = 1 + 1 + (PAGE_ROWS + 1) + 1 + 1 + 1;

/// Rows of the live area while it shows the Files list.
pub(crate) const FILES_LIVE_ROWS: u16 = LIVE_ROWS - PAGE_ROWS + LIST_LINES;

/// Rows of the live area while it shows the theme picker of the first run, with the description.
pub(crate) const THEME_LIVE_ROWS: u16 = LIVE_ROWS - PAGE_ROWS + THEME_PICKER_ROWS + 1;

/// Rows of the live area while it shows Settings, the new name or the theme picker of Settings:
/// the more of the Settings rows and the theme picker rows, then the description.
pub(crate) const SETTINGS_LIVE_ROWS: u16 = {
    let rows = if SETTINGS_ROWS > THEME_PICKER_ROWS {
        SETTINGS_ROWS
    } else {
        THEME_PICKER_ROWS
    };
    LIVE_ROWS - PAGE_ROWS + rows + 1
};

/// Rows of a theme picker: a title and a row for each theme.
const THEME_PICKER_ROWS: u16 = 1 + THEME_ROWS;

/// Rows of Settings: the machine name, the theme, a blank row, the three paths, the remote URL and
/// how to change or add it.
const SETTINGS_ROWS: u16 = 2 + 1 + 3 + 2;

/// One row for each theme.
const THEME_ROWS: u16 = {
    assert!(THEMES.len() <= u16::MAX as usize);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the assert above bounds it"
    )]
    let rows = THEMES.len() as u16;
    rows
};

/// The rows of the live area for `screen`.
pub(crate) fn live_rows(screen: &Screen) -> u16 {
    match screen {
        Screen::Files(_) | Screen::ChooseValues(_) => FILES_LIVE_ROWS,
        Screen::FirstRunTheme(_) => THEME_LIVE_ROWS,
        Screen::Settings(_) | Screen::Rename(_) | Screen::SettingsTheme(_) => SETTINGS_LIVE_ROWS,
        _ => LIVE_ROWS,
    }
}

/// The rows the [`Page`] of `screen` may fill, its description included.
fn page_rows(screen: &Screen) -> usize {
    usize::from(live_rows(screen) - (LIVE_ROWS - PAGE_ROWS))
}

/// Makes the live area of an inline `terminal` `rows` high, starting on its top row, and clears
/// from that row down. The terminal scrolls up when the new area does not fit below that row.
pub(crate) fn set_live_rows<B: Backend + Clone>(
    terminal: &mut Terminal<B>,
    rows: u16,
) -> Result<(), B::Error> {
    clear_live_rows(terminal)?;
    start_live_rows(terminal, rows)
}

/// Makes a new terminal on the same backend, its live area `rows` high from the row of the cursor.
fn start_live_rows<B: Backend + Clone>(
    terminal: &mut Terminal<B>,
    rows: u16,
) -> Result<(), B::Error> {
    let options = TerminalOptions {
        viewport: Viewport::Inline(rows),
    };
    *terminal = Terminal::with_options(terminal.backend().clone(), options)?;
    Ok(())
}

/// Clears from the top row of the live area down and leaves the cursor on that row. Unlike
/// [`Terminal::clear`], does not ask the terminal where the cursor is, which waits for an answer
/// and takes what is typed meanwhile. The next draw on the same terminal does not repaint what was
/// cleared, so make a new one to draw again.
pub(crate) fn clear_live_rows<B: Backend>(terminal: &mut Terminal<B>) -> Result<(), B::Error> {
    let top = terminal.get_frame().area().as_position();
    clear_from(terminal, top)
}

/// Clears from `top` down and leaves the cursor there.
fn clear_from<B: Backend>(terminal: &mut Terminal<B>, top: Position) -> Result<(), B::Error> {
    terminal.set_cursor_position(top)?;
    terminal.backend_mut().clear_region(ClearType::AfterCursor)
}

/// Draws `app` in the live area in `theme`, and returns where the cursor is shown, or `None` when
/// it is hidden. `now` is the time the status line counts from.
fn draw(frame: &mut Frame, app: &App, now: SystemTime, theme: &Theme) -> Option<Position> {
    let [_, rule, content, keys, status, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_rule(frame, rule, theme);
    let list_page = |list: &FileList| {
        let visible = usize::from(content.height.saturating_sub(1).min(LIST_LINES));
        files::page(
            list,
            app.running_label(),
            visible,
            usize::from(content.width),
            theme,
        )
    };
    let page = match app.screen() {
        Screen::Busy(label) => busy::page(label, app.offers_forced_quit()),
        Screen::Ask(ask) => ask::page(ask, theme),
        Screen::FirstRunTheme(cursor) => settings::first_run_theme_page(*cursor, theme),
        Screen::FirstRun(form) => setup::page(form, theme),
        Screen::NameMachine(input) => setup::name_page(input, theme),
        Screen::Menu(item) => menu::page(*item, theme),
        Screen::Files(list) => list_page(list),
        Screen::ChooseValues(converting) => list_page(&converting.list),
        Screen::ConfirmFiles(_) => files::confirm_page(theme),
        Screen::ConfirmConvert(..) => files::convert_page(theme),
        Screen::Settings(item) => settings::page(app, *item, theme),
        Screen::Rename(input) => settings::rename_page(app, input, theme),
        Screen::SettingsTheme(cursor) => {
            settings::settings_theme_page(*cursor, app.appearance(), theme)
        }
        Screen::Stopped { update } => busy::stopped_page(*update),
        Screen::UpdateOffer(version) => menu::update_page(*version, theme),
    };
    debug_assert!(
        page.rows.len() + usize::from(page.description.is_some()) <= page_rows(app.screen()),
        "a page has more rows than its live area"
    );
    let keys_width = usize::from(keys.width);
    let keys_text = match page.progress {
        Some(text) => cut(Line::styled(text, theme.text), keys_width),
        None => keys_line(page.keys, keys_width, theme),
    };
    frame.render_widget(Paragraph::new(keys_text), keys);
    let cursor = page.render(frame, content, theme);
    let status_text = status_line(app, now, theme);
    let status_text = cut(status_text, usize::from(status.width));
    frame.render_widget(Paragraph::new(status_text), status);
    cursor
}

fn draw_rule(frame: &mut Frame, area: Rect, theme: &Theme) {
    frame.render_widget(Block::new().borders(Borders::TOP).style(theme.rule), area);
}

/// A key and what it does.
type Key = (&'static str, &'static str);

/// The spans of each of `parts` in one line, with ` · ` in the rule style between parts.
fn separated<P>(parts: impl IntoIterator<Item = P>, theme: &Theme) -> Line<'static>
where
    P: IntoIterator<Item = Span<'static>>,
{
    let mut spans = Vec::new();
    for (at, part) in parts.into_iter().enumerate() {
        if at > 0 {
            spans.push(Span::styled(" · ", theme.rule));
        }
        spans.extend(part);
    }
    Line::from(spans)
}

/// `keys` as `<key> <action> · <key> <action>` in `width` cells: as many keys from the first as fit
/// before ` · …`, when not all of them fit.
fn keys_line(keys: &[Key], width: usize, theme: &Theme) -> Line<'static> {
    let line = |keys: &[Key]| {
        separated(
            keys.iter().map(|&(key, action)| {
                [
                    Span::styled(key, theme.key),
                    Span::styled(format!(" {action}"), theme.text),
                ]
            }),
            theme,
        )
    };
    let all = line(keys);
    if line_cells(&all) <= width {
        return all;
    }
    for shown in (1..keys.len()).rev() {
        let mut some = line(&keys[..shown]);
        some.spans.push(Span::styled(" · …", theme.rule));
        if line_cells(&some) <= width {
            return some;
        }
    }
    cut(all, width)
}

/// What [`Page::field`] puts between its label and its text.
const FIELD_SEPARATOR: &str = " › ";

/// What the live area shows: its rows, a rule below them, then its description, [`cut`] to the
/// width. A page without rows keeps one empty row above the rule. Rows are not wrapped; a row with
/// the cursor beyond the right edge is shifted left by whole characters until the cursor shows.
/// Rows below the area are not drawn.
#[derive(Default)]
struct Page {
    rows: Vec<Line<'static>>,
    description: Option<&'static str>,
    keys: &'static [Key],
    /// Shown in place of the keys.
    progress: Option<&'static str>,
    /// Column and row of the cursor.
    cursor: Option<(usize, usize)>,
}

impl Page {
    fn row(&mut self, line: Line<'static>) {
        self.rows.push(line);
    }

    /// Text below the rule.
    fn description(&mut self, text: &'static str) {
        self.description = Some(text);
    }

    /// A field showing `before` and `after` after `label`, with the cursor between them when
    /// `focused`.
    fn field(&mut self, label: &str, before: &str, after: &str, focused: bool, theme: &Theme) {
        let label = format!("{label}{FIELD_SEPARATOR}");
        if focused {
            let column = text_cells(&label) + text_cells(before);
            self.cursor = Some((column, self.rows.len()));
        }
        self.rows.push(Line::from(vec![
            Span::styled(label, theme.title),
            Span::raw(format!("{before}{after}")),
        ]));
    }

    /// A field showing `input`.
    fn text_field(&mut self, label: &str, input: &TextInput, focused: bool, theme: &Theme) {
        let (before, after) = input.split_at_cursor();
        self.field(label, before, after, focused, theme);
    }

    /// Draws the page in `area` and returns where the cursor is shown, or `None` when it is hidden.
    fn render(self, frame: &mut Frame, area: Rect, theme: &Theme) -> Option<Position> {
        let mut shown_cursor = None;
        let fields = self.rows.len().max(1);
        let below = |by: usize| {
            Rect {
                y: offset(area.y, by),
                height: 1,
                ..area
            }
            .intersection(area)
        };
        draw_rule(frame, below(fields), theme);
        let width = usize::from(area.width);
        if let Some(text) = self.description {
            let paragraph = Paragraph::new(cut(Line::styled(text, theme.text), width));
            frame.render_widget(paragraph, below(fields + 1));
        }
        for (row, line) in self.rows.into_iter().enumerate() {
            let line_area = below(row);
            let mut shift = 0;
            if let Some((column, _)) = self.cursor.filter(|&(_, cursor_row)| cursor_row == row) {
                shift = whole_graphemes(&line, (column + 1).saturating_sub(width));
                let position =
                    Position::new(offset(area.x, column.saturating_sub(shift)), line_area.y);
                if area.contains(position) {
                    frame.set_cursor_position(position);
                    shown_cursor = Some(position);
                }
            }
            let paragraph = Paragraph::new(line).scroll((0, cells(shift)));
            frame.render_widget(paragraph, line_area);
        }
        shown_cursor
    }
}

/// The width of the fewest leading graphemes of `line` that are together at least `at_least`
/// cells wide, or the width of the whole `line` when it is narrower.
fn whole_graphemes(line: &Line, at_least: usize) -> usize {
    let mut width = 0;
    for grapheme in line.styled_graphemes(Style::default()) {
        if width >= at_least {
            break;
        }
        width += symbol_cells(grapheme.symbol);
    }
    width
}

/// The cells `symbol`, one grapheme, takes on the screen.
fn symbol_cells(symbol: &str) -> usize {
    usize::from(symbol.cell_width())
}

/// The cells `text` takes on the screen: the sum of the widths of its graphemes.
fn text_cells(text: &str) -> usize {
    line_cells(&Line::raw(text))
}

/// The cells `line` takes on the screen: the sum of the widths of its graphemes.
fn line_cells(line: &Line) -> usize {
    line.styled_graphemes(Style::default())
        .map(|grapheme| symbol_cells(grapheme.symbol))
        .sum()
}

/// `line` when it fits in `width` cells, else its first whole graphemes and `…`, exactly `width`
/// cells wide. Each span keeps its style.
fn cut(line: Line<'static>, width: usize) -> Line<'static> {
    if line_cells(&line) <= width {
        return line;
    }
    let style = line.style;
    if width == 0 {
        return Line::default().style(style);
    }
    let room = width - 1;
    let mut kept = Vec::new();
    let mut used = 0;
    'spans: for span in &line.spans {
        let mut text = String::new();
        for grapheme in span.styled_graphemes(Style::default()) {
            let grapheme_width = symbol_cells(grapheme.symbol);
            if used + grapheme_width > room {
                kept.push(Span::styled(text, span.style));
                break 'spans;
            }
            text.push_str(grapheme.symbol);
            used += grapheme_width;
        }
        kept.push(Span::styled(text, span.style));
    }
    kept.push(Span::raw(format!("{}…", " ".repeat(room - used))));
    Line::from(kept).style(style)
}

/// `line` exactly `width` cells wide: filled with spaces, or [`cut`].
fn fit(line: Line<'static>, width: usize) -> Line<'static> {
    let mut line = cut(line, width);
    let used = line_cells(&line);
    if used < width {
        line.spans.push(Span::raw(" ".repeat(width - used)));
    }
    line
}

/// `n` as a count of screen cells, stopping at the largest one.
fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// `base + by` in screen cells, stopping at the largest coordinate.
fn offset(base: u16, by: usize) -> u16 {
    base.saturating_add(cells(by))
}

/// `kumo <version> · <machine> · <n> files · last sync <when> · <n> commits not pushed`. In place
/// of the parts after the version: `status unavailable` when the status could not be read,
/// `not set up` during the first run, or `data repository not open`. When a newer version is
/// known, `update available` follows the version.
fn status_line(app: &App, now: SystemTime, theme: &Theme) -> Line<'static> {
    let mut parts = vec![Span::styled(format!("kumo {VERSION}"), theme.text)];
    if app.update_available() {
        parts.push(Span::styled("update available", theme.pending));
    }
    match app.status_read() {
        StatusRead::Unread { .. } => parts.push(Span::styled("status unavailable", theme.text)),
        StatusRead::NotOpen if app.in_first_run() => {
            parts.push(Span::styled("not set up", theme.text));
        }
        StatusRead::NotOpen => parts.push(Span::styled("data repository not open", theme.text)),
        StatusRead::Read(status) => {
            parts.extend([
                Span::styled(status.machine_name.to_string(), theme.value),
                Span::styled(count(status.tracked, "file"), theme.count),
                Span::styled(
                    format!("last sync {}", ago(now, status.last_sync)),
                    theme.text,
                ),
            ]);
            if let Some(unpushed) = status.unpushed.filter(|&n| n > 0) {
                let text = format!("{} not pushed", count(unpushed, "commit"));
                parts.push(Span::styled(text, theme.pending));
            }
        }
    }
    separated(parts.into_iter().map(|span| [span]), theme)
}

/// How long before `now` the Unix time `then` was, in the largest whole unit.
fn ago(now: SystemTime, then: Option<u64>) -> String {
    let Some(then) = then else {
        return "never".to_owned();
    };
    let now = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let seconds = now.saturating_sub(then);
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        _ => format!("{} ago", count(seconds / 86_400, "day")),
    }
}

#[cfg(test)]
mod tests;

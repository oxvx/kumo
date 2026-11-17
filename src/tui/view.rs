//! Draws the live area at the bottom of the terminal from the [`App`] on every event, and prints
//! finished [`Note`]s above it, where they stay in the terminal's scrollback.

mod ask;
mod busy;
mod files;
mod first_run;
mod menu;
mod notes;

use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::buffer::CellWidth;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

pub(crate) use notes::print_notes;

use crate::sync::RepoStatus;
use crate::tui::app::{App, Screen, VERSION, count};
use crate::tui::input::TextInput;
use crate::tui::theme::Theme;

/// Rows a [`Page`] can show besides its rule: its rows and its description together.
const PAGE_ROWS: u16 = 2;

/// Rows of the live area: a blank row, a rule, a [`Page`] with its rule, the keys, the status and a
/// blank row.
pub(crate) const LIVE_ROWS: u16 = 1 + 1 + (PAGE_ROWS + 1) + 1 + 1 + 1;

/// Draws `app` in the live area in `theme`. `now` is the time the status line counts from.
pub(crate) fn draw(frame: &mut Frame, app: &App, now: SystemTime, theme: &Theme) {
    let [_, rule, content, keys, status, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(PAGE_ROWS + 1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    draw_rule(frame, rule, theme);
    let page = match app.screen() {
        Screen::Busy(label) => busy::page(label),
        Screen::Ask(ask) => ask::page(ask, theme),
        Screen::FirstRun(form) => first_run::page(form, theme),
        Screen::NameMachine(input) => first_run::name_page(input, theme),
        Screen::Menu(item) => menu::page(*item, theme),
        Screen::Files { input, .. } => files::page(input, theme),
        Screen::Stopped => busy::stopped(),
    };
    frame.render_widget(Paragraph::new(keys_line(page.keys, theme)), keys);
    page.render(frame, content, theme);
    let status_text = status_line(app.status(), now, theme);
    frame.render_widget(Paragraph::new(status_text), status);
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

/// `keys` as `<key> <action> · <key> <action>`.
fn keys_line(keys: &[Key], theme: &Theme) -> Line<'static> {
    let parts = keys.iter().map(|&(key, action)| {
        [
            Span::styled(key, theme.key),
            Span::styled(format!(" {action}"), theme.text),
        ]
    });
    separated(parts, theme)
}

/// What the live area shows: its rows, a rule below them, then its description. A page without
/// rows keeps one empty row above the rule. Rows are not wrapped; a row with the cursor beyond the
/// right edge is shifted left by whole characters until the cursor shows.
#[derive(Default)]
struct Page {
    rows: Vec<Line<'static>>,
    description: Option<&'static str>,
    keys: &'static [Key],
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
        let label = format!("{label} › ");
        if focused {
            let column = Span::raw(&label).width() + Span::raw(before).width();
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

    fn render(self, frame: &mut Frame, area: Rect, theme: &Theme) {
        debug_assert!(
            self.rows.len() + usize::from(self.description.is_some()) <= usize::from(PAGE_ROWS),
            "a page has more rows than the live area"
        );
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
        if let Some(text) = self.description {
            let paragraph = Paragraph::new(Line::styled(text, theme.text));
            frame.render_widget(paragraph, below(fields + 1));
        }
        let width = usize::from(area.width);
        for (row, line) in self.rows.into_iter().enumerate() {
            let line_area = below(row);
            let mut shift = 0;
            if let Some((column, _)) = self.cursor.filter(|&(_, cursor_row)| cursor_row == row) {
                shift = whole_graphemes(&line, (column + 1).saturating_sub(width));
                let position =
                    Position::new(offset(area.x, column.saturating_sub(shift)), line_area.y);
                if area.contains(position) {
                    frame.set_cursor_position(position);
                }
            }
            let paragraph = Paragraph::new(line).scroll((0, cells(shift)));
            frame.render_widget(paragraph, line_area);
        }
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
        width += usize::from(grapheme.symbol.cell_width());
    }
    width
}

/// `n` as a count of screen cells, stopping at the largest one.
fn cells(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// `base + by` in screen cells, stopping at the largest coordinate.
fn offset(base: u16, by: usize) -> u16 {
    base.saturating_add(cells(by))
}

/// `kumo <version> · <machine> · <n> files · last sync <when> · <n> commits not pushed`.
fn status_line(status: Option<&RepoStatus>, now: SystemTime, theme: &Theme) -> Line<'static> {
    let mut parts = vec![Span::styled(format!("kumo {VERSION}"), theme.text)];
    match status {
        None => parts.push(Span::styled("not set up", theme.text)),
        Some(status) => {
            let tracked = u64::try_from(status.tracked).unwrap_or(u64::MAX);
            parts.extend([
                Span::styled(status.machine_name.to_string(), theme.value),
                Span::styled(count(tracked, "file"), theme.count),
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

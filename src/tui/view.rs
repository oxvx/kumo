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
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};

pub(crate) use notes::print_notes;

use crate::sync::RepoStatus;
use crate::tui::app::{App, Report, Screen, VERSION, count};
use crate::tui::input::TextInput;
use crate::tui::theme;

/// Rows of the live area: a rule, the current question, the keys and the status.
pub(crate) const LIVE_ROWS: u16 = 10;

/// Draws `app` in the live area. `now` is the time the status line counts from.
pub(crate) fn draw(frame: &mut Frame, app: &App, now: SystemTime) {
    let [rule, content, keys, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(Block::new().borders(Borders::TOP).style(theme::KEYS), rule);
    let page = match app.screen() {
        Screen::Busy(label) => busy::page(label, app.quitting()),
        Screen::Ask(ask) => ask::page(ask),
        Screen::FirstRun(form) => first_run::page(form),
        Screen::NameMachine { input, error } => first_run::name_page(input, error.as_ref()),
        Screen::Menu(item) => menu::page(*item),
        Screen::Files { input, error } => files::page(input, error.as_ref()),
        Screen::Stopped => busy::stopped(),
    };
    frame.render_widget(Paragraph::new(page.keys).style(theme::KEYS), keys);
    page.render(frame, content);
    let status_text = status_line(app.status(), now);
    frame.render_widget(Paragraph::new(status_text).style(theme::KEYS), status);
}

/// What the live area shows. `head` is drawn without wrapping, so that the cursor can be placed in
/// it; a line with the cursor beyond the right edge is shifted left until the cursor shows. `body`
/// follows it, wrapped.
#[derive(Default)]
struct Page {
    head: Vec<Line<'static>>,
    body: Vec<Line<'static>>,
    keys: &'static str,
    /// Column and row of the cursor in `head`.
    cursor: Option<(usize, usize)>,
}

impl Page {
    fn head(&mut self, line: Line<'static>) {
        self.head.push(line);
    }

    fn body(&mut self, text: &str, style: Style) {
        for line in text.lines() {
            self.body.push(Line::styled(line.to_owned(), style));
        }
    }

    /// A field showing `before` and `after` after `label`, with the cursor between them when
    /// `focused`.
    fn field(&mut self, label: &str, before: &str, after: &str, focused: bool) {
        let label = format!("{label} › ");
        if focused {
            let column = Span::raw(&label).width() + Span::raw(before).width();
            self.cursor = Some((column, self.head.len()));
        }
        self.head.push(Line::from(vec![
            Span::styled(label, theme::TITLE),
            Span::raw(format!("{before}{after}")),
        ]));
    }

    /// A field showing `input`.
    fn text_field(&mut self, label: &str, input: &TextInput, focused: bool) {
        let (before, after) = input.split_at_cursor();
        self.field(label, before, after, focused);
    }

    /// The report's message, details and hint in the body.
    fn report(&mut self, report: &Report) {
        let style = if report.failed {
            theme::ERROR
        } else {
            Style::new()
        };
        self.body(&report.message, style);
        for detail in &report.details {
            self.body(&format!("  {detail}"), style);
        }
        if let Some(hint) = report.hint {
            self.body(hint, theme::HINT);
        }
    }

    fn render(self, frame: &mut Frame, area: Rect) {
        let [head, body] = Layout::vertical([
            Constraint::Length(cells(self.head.len())),
            Constraint::Min(0),
        ])
        .areas(area);
        let width = usize::from(head.width);
        for (row, line) in self.head.into_iter().enumerate() {
            let line_area = Rect {
                y: offset(head.y, row),
                height: 1,
                ..head
            }
            .intersection(head);
            let mut shift = 0;
            if let Some((column, _)) = self.cursor.filter(|&(_, cursor_row)| cursor_row == row) {
                shift = (column + 1).saturating_sub(width);
                let position = Position::new(offset(head.x, column - shift), line_area.y);
                if head.contains(position) {
                    frame.set_cursor_position(position);
                }
            }
            let paragraph = Paragraph::new(line).scroll((0, cells(shift)));
            frame.render_widget(paragraph, line_area);
        }
        let body_paragraph = Paragraph::new(self.body).wrap(Wrap { trim: false });
        frame.render_widget(body_paragraph, body);
    }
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
fn status_line(status: Option<&RepoStatus>, now: SystemTime) -> String {
    let Some(status) = status else {
        return format!("kumo {VERSION} · not set up");
    };
    let tracked = u64::try_from(status.tracked).unwrap_or(u64::MAX);
    let mut parts = vec![
        format!("kumo {VERSION}"),
        status.machine_name.to_string(),
        count(tracked, "file"),
        format!("last sync {}", ago(now, status.last_sync)),
    ];
    if let Some(unpushed) = status.unpushed.filter(|&n| n > 0) {
        parts.push(format!("{} not pushed", count(unpushed, "commit")));
    }
    parts.join(" · ")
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

//! The lines of finished notes, printed above the live area.

use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::tui::app::{Note, VERSION};
use crate::tui::theme;

/// Rows printed with one [`Terminal::insert_before`].
const ROWS_AT_ONCE: usize = 1_000;

/// A cloud with two eyes, rows of equal width. `█` is a cell filled with [`theme::CLOUD`].
pub(super) const CLOUD_ART: [&str; 3] = [
    "    ██████ █████    ",
    "  █████ ████ █████  ",
    " ██████████████████ ",
];

/// `row` of [`CLOUD_ART`] as one space for each character. A filled cell is drawn as its
/// background, not as a block character.
fn cloud_row(row: &str) -> Vec<Span<'static>> {
    row.chars()
        .map(|c| {
            let style = if c == '█' {
                theme::CLOUD
            } else {
                Style::new()
            };
            Span::styled(" ", style)
        })
        .collect()
}

/// The cloud with the name and the version, a tagline and the data repository beside it.
fn banner() -> Vec<Line<'static>> {
    let beside = [
        vec![
            Span::styled("kumo", theme::NAME),
            Span::styled(format!(" {VERSION}"), theme::TEXT),
        ],
        vec![Span::styled("A soft cloud of your own", theme::TEXT)],
        vec![Span::styled("~/.kumo", theme::VALUE)],
    ];
    let mut lines = vec![Line::default()];
    for (cloud, text) in CLOUD_ART.into_iter().zip(beside) {
        let mut spans = cloud_row(cloud);
        spans.push(Span::raw("    "));
        spans.extend(text);
        lines.push(Line::from(spans));
    }
    lines
}

/// One line for each line of `text`, the first after `first`, the others after `rest`.
fn indented(text: &str, first: &str, rest: &str, style: Style) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = text
        .lines()
        .enumerate()
        .map(|(at, line)| {
            let prefix = if at == 0 { first } else { rest };
            Line::styled(format!("{prefix}{line}"), style)
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::styled(first.to_owned(), style));
    }
    lines
}

/// The lines `note` prints as.
pub(super) fn lines(note: &Note) -> Vec<Line<'static>> {
    match note {
        Note::Banner => banner(),
        Note::Heading(text) => vec![
            Line::default(),
            Line::from(vec![
                Span::styled("● ", theme::BULLET),
                Span::styled(*text, theme::TITLE),
            ]),
        ],
        Note::Entered { label, value } => vec![Line::from(vec![
            Span::styled(format!("  {label} › "), theme::TEXT),
            Span::styled(value.clone(), theme::VALUE),
        ])],
        Note::Done(text) => indented(text, "  ✓ ", "    ", theme::DONE),
        Note::Failed(text) => indented(text, "  ✗ ", "    ", theme::ERROR),
        Note::Detail(text) => indented(text, "    ", "    ", Style::new()),
        Note::Hint(text) => indented(text, "  ", "  ", theme::HINT),
        Note::Info(text) => indented(text, "  ", "  ", Style::new()),
    }
}

/// Prints `notes` above the live area of an inline `terminal`. Lines wider than the terminal are
/// wrapped, except the banner's, which are cut at the right edge.
pub(crate) fn print_notes<B: Backend>(
    terminal: &mut Terminal<B>,
    notes: &[Note],
) -> Result<(), B::Error> {
    terminal.autoresize()?;
    let width = usize::from(terminal.size()?.width.max(1));
    let rows: Vec<Line<'static>> = notes
        .iter()
        .flat_map(|note| match note {
            Note::Banner => lines(note),
            _ => lines(note)
                .into_iter()
                .flat_map(|line| wrap(line, width))
                .collect(),
        })
        .collect();
    for chunk in rows.chunks(ROWS_AT_ONCE) {
        let height = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
        terminal.insert_before(height, |buffer| {
            Paragraph::new(chunk.to_vec()).render(buffer.area, buffer);
        })?;
    }
    Ok(())
}

/// `line` split into rows of at most `width` cells. A word that fits in a row starts a new row
/// when it does not fit in the current one; a wider word is broken where the row ends. A space
/// that does not fit at the end of a row is dropped, and a row holding only spaces is not ended.
pub(super) fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let mut rows = Rows::new(line.style);
    for span in line.spans {
        for word in span.content.split_inclusive(' ') {
            let word_width = Span::raw(word.trim_end_matches(' ')).width();
            if word_width <= width && rows.used + word_width > width {
                rows.next_row();
            }
            for c in word.chars() {
                let c_width = Span::raw(c.to_string()).width();
                if rows.used + c_width > width {
                    if c == ' ' {
                        continue;
                    }
                    rows.next_row();
                }
                rows.push(c, c_width, span.style);
            }
        }
    }
    rows.finish()
}

/// Rows being filled by [`wrap`]. Characters of one style next to each other share a span.
struct Rows {
    style: Style,
    done: Vec<Line<'static>>,
    spans: Vec<Span<'static>>,
    text: String,
    text_style: Style,
    /// Cells used in the current row.
    used: usize,
    /// Whether the current row holds anything but spaces.
    visible: bool,
}

impl Rows {
    fn new(style: Style) -> Self {
        Self {
            style,
            done: Vec::new(),
            spans: Vec::new(),
            text: String::new(),
            text_style: Style::new(),
            used: 0,
            visible: false,
        }
    }

    fn push(&mut self, c: char, width: usize, style: Style) {
        if style != self.text_style {
            self.end_span();
            self.text_style = style;
        }
        self.text.push(c);
        self.used += width;
        self.visible |= c != ' ';
    }

    fn end_span(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.spans.push(Span::styled(text, self.text_style));
        }
    }

    /// Ends the current row unless it holds only spaces.
    fn next_row(&mut self) {
        if !self.visible {
            return;
        }
        self.end_span();
        let spans = std::mem::take(&mut self.spans);
        self.done.push(Line::from(spans).style(self.style));
        self.used = 0;
        self.visible = false;
    }

    fn finish(mut self) -> Vec<Line<'static>> {
        self.end_span();
        let spans = std::mem::take(&mut self.spans);
        self.done.push(Line::from(spans).style(self.style));
        self.done
    }
}

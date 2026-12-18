//! The lines of finished notes, printed above the live area.

use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::tui::app::{DiffKind, DiffLine, Note, VERSION};
use crate::tui::theme::Theme;
use crate::tui::view::FIELD_SEPARATOR;

/// Rows printed with one [`Terminal::insert_before`].
const ROWS_AT_ONCE: usize = 1_000;

/// A cloud with two eyes, rows of equal width. `█` is a cell filled with the cloud style.
pub(super) const CLOUD_ART: [&str; 3] = [
    "    ██████ █████    ",
    "  █████ ████ █████  ",
    " ██████████████████ ",
];

/// `row` of [`CLOUD_ART`] as one space for each character. A filled cell is drawn as its
/// background, not as a block character.
fn cloud_row(row: &str, theme: &Theme) -> Vec<Span<'static>> {
    row.chars()
        .map(|c| {
            let style = if c == '█' {
                theme.cloud
            } else {
                Style::new()
            };
            Span::styled(" ", style)
        })
        .collect()
}

/// The cloud with the name and the version, a tagline and the data repository beside it.
fn banner(theme: &Theme) -> Vec<Line<'static>> {
    let beside = [
        vec![
            Span::styled("kumo", theme.name),
            Span::styled(format!(" {VERSION}"), theme.text),
        ],
        vec![Span::styled("A soft cloud of your own", theme.text)],
        vec![Span::styled("~/.kumo", theme.value)],
    ];
    let mut lines = vec![Line::default()];
    for (cloud, text) in CLOUD_ART.into_iter().zip(beside) {
        let mut spans = cloud_row(cloud, theme);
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

/// The lines of a diff after a column of line numbers, removed and added lines in their own styles
/// with their numbers and signs in the matching mark style.
fn diff_lines(lines: &[DiffLine], theme: &Theme) -> Vec<Line<'static>> {
    let width = lines
        .iter()
        .filter_map(|line| line.number)
        .max()
        .map_or(1, |n| n.to_string().len());
    lines
        .iter()
        .map(|line| {
            let number = line.number.map_or_else(String::new, |n| n.to_string());
            let text = &line.text;
            let (sign, mark, row) = match line.kind {
                DiffKind::Context => (' ', theme.text, Style::new()),
                DiffKind::Removed => ('-', theme.removed_mark, theme.removed),
                DiffKind::Added => ('+', theme.added_mark, theme.added),
                DiffKind::Gap => return Line::styled(format!("  {:>width$}", "⋮"), theme.text),
                DiffKind::Remark => return Line::styled(format!("  {text}"), theme.text),
            };
            Line::from(vec![
                Span::styled(format!("  {number:>width$} {sign} "), mark),
                Span::raw(text.clone()),
            ])
            .style(row)
        })
        .collect()
}

/// `line` exactly `width` cells wide: filled with spaces, or cut with `…` as its last cell.
fn fit(line: Line<'static>, width: usize) -> Line<'static> {
    let style = line.style;
    let used = line.width();
    let mut spans = line.spans;
    if used <= width {
        spans.push(Span::raw(" ".repeat(width - used)));
        return Line::from(spans).style(style);
    }
    let room = width - 1;
    let mut kept = Vec::new();
    let mut used = 0;
    'spans: for span in spans {
        let mut text = String::new();
        for c in span.content.chars() {
            let c_width = Span::raw(c.to_string()).width();
            if used + c_width > room {
                kept.push(Span::styled(text, span.style));
                break 'spans;
            }
            text.push(c);
            used += c_width;
        }
        kept.push(Span::styled(text, span.style));
    }
    kept.push(Span::raw(format!("{}…", " ".repeat(room - used))));
    Line::from(kept).style(style)
}

/// The lines `note` prints as in `theme`.
pub(super) fn lines(note: &Note, theme: &Theme) -> Vec<Line<'static>> {
    match note {
        Note::Banner => banner(theme),
        Note::Heading(text) => vec![
            Line::default(),
            Line::from(vec![
                Span::styled("● ", theme.bullet),
                Span::styled(*text, theme.title),
            ]),
        ],
        Note::Entered { label, value } => vec![Line::from(vec![
            Span::styled(format!("  {label}{FIELD_SEPARATOR}"), theme.text),
            Span::styled(value.clone(), theme.value),
        ])],
        Note::Done(text) => indented(text, "  ✓ ", "    ", theme.done),
        Note::Failed(text) => indented(text, "  ✗ ", "    ", theme.error),
        Note::Detail(text) => indented(text, "    ", "    ", Style::new()),
        Note::Hint(text) => indented(text, "  ", "  ", theme.hint),
        Note::Warning(text) => indented(text, "  ! ", "    ", theme.warning),
        Note::Info(text) => indented(text, "  ", "  ", Style::new()),
        Note::Diff(lines) => diff_lines(lines, theme),
    }
}

/// Prints `notes` in `theme` above the live area of an inline `terminal`. Lines wider than the
/// terminal are wrapped, except the banner's, which are cut at the right edge, and a diff's, which
/// are cut with `…` and fill the row.
pub(crate) fn print_notes<B: Backend>(
    terminal: &mut Terminal<B>,
    notes: &[Note],
    theme: &Theme,
) -> Result<(), B::Error> {
    terminal.autoresize()?;
    let width = usize::from(terminal.size()?.width.max(1));
    let rows: Vec<Line<'static>> = notes
        .iter()
        .flat_map(|note| match note {
            Note::Banner => lines(note, theme),
            Note::Diff(_) => lines(note, theme)
                .into_iter()
                .map(|line| fit(line, width))
                .collect(),
            _ => lines(note, theme)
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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::tui::theme;

    /// Text of a diff line, without control characters: letters, wide, combining and bidi
    /// characters, any printable text, or a long line. Never U+FE0E, U+FE0F, U+200D,
    /// U+1F3FB–U+1F3FF or U+0644: after an emoji or before an alef they make a string's width
    /// differ from the sum of its characters' widths, which `fit` adds up.
    fn diff_text() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => "[a-z 가é\u{301}\u{202e}…]{0,40}",
            1 => "[\\PC&&[^\u{FE0E}\u{FE0F}\u{200D}\u{1F3FB}-\u{1F3FF}\u{644}]]{0,20}",
            1 => "[a가]{0,200}",
        ]
    }

    /// A diff line of any kind, with or without a number.
    fn diff_line() -> impl Strategy<Value = DiffLine> {
        (
            prop::sample::select(vec![
                DiffKind::Context,
                DiffKind::Removed,
                DiffKind::Added,
                DiffKind::Gap,
                DiffKind::Remark,
            ]),
            prop::option::of(1..100_000usize),
            diff_text(),
        )
            .prop_map(|(kind, number, text)| DiffLine { kind, number, text })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn fitted_diff_lines_are_exactly_as_wide_as_the_terminal(
            lines in prop::collection::vec(diff_line(), 1..8),
            width in 1..120usize,
        ) {
            for line in diff_lines(&lines, &theme::DARK) {
                let fitted = fit(line.clone(), width);
                prop_assert_eq!(fitted.width(), width, "{:?} -> {:?}", line, fitted);
            }
        }
    }
}

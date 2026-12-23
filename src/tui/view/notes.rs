//! The lines of finished notes, printed above the live area.

use ratatui::Terminal;
use ratatui::backend::Backend;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget};

use crate::tui::app::{DiffKind, DiffLine, Note, VERSION};
use crate::tui::theme::Theme;
use crate::tui::view::{FIELD_SEPARATOR, fit, symbol_cells, text_cells};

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

/// The cells by which the rows of `note` after its first are indented when they are wrapped.
fn hang(note: &Note) -> usize {
    match note {
        Note::Done(_) | Note::Failed(_) | Note::Detail(_) | Note::Warning(_) => 4,
        _ => 2,
    }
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
                .flat_map(|line| wrap(line, width, hang(note)))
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

/// `line` split into rows of at most `width` cells, except a row of one grapheme wider than that,
/// each row after the first starting with `hang` spaces, or none when `width` leaves fewer than two
/// cells after them. A word that fits in a row starts a new row when it does not fit in the current
/// one; a wider word is broken between graphemes where the row ends. A space that does not fit at
/// the end of a row ends it and is dropped, as are the spaces at the start of the rows after the
/// first; a row holding only spaces is dropped.
pub(super) fn wrap(line: Line<'static>, width: usize, hang: usize) -> Vec<Line<'static>> {
    let hang = if hang + 2 > width { 0 } else { hang };
    let mut rows = Rows::new(line.style, hang);
    for span in line.spans {
        for word in span.content.split_inclusive(' ') {
            let word_width = text_cells(word.trim_end_matches(' '));
            if word_width + hang <= width && rows.used + word_width > width {
                rows.next_row();
            }
            for grapheme in Span::raw(word).styled_graphemes(Style::default()) {
                let grapheme_width = symbol_cells(grapheme.symbol);
                if grapheme.symbol == " " && !rows.visible && !rows.done.is_empty() {
                    continue;
                }
                if rows.used + grapheme_width > width {
                    rows.next_row();
                    if grapheme.symbol == " " {
                        continue;
                    }
                }
                rows.push(grapheme.symbol, grapheme_width, span.style);
            }
        }
    }
    rows.finish()
}

/// Rows being filled by [`wrap`]. Graphemes of one style next to each other share a span.
struct Rows {
    style: Style,
    /// The spaces each row after the first starts with.
    hang: usize,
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
    fn new(style: Style, hang: usize) -> Self {
        Self {
            style,
            hang,
            done: Vec::new(),
            spans: Vec::new(),
            text: String::new(),
            text_style: Style::new(),
            used: 0,
            visible: false,
        }
    }

    fn push(&mut self, grapheme: &str, width: usize, style: Style) {
        if style != self.text_style {
            self.end_span();
            self.text_style = style;
        }
        self.text.push_str(grapheme);
        self.used += width;
        self.visible |= grapheme != " ";
    }

    fn end_span(&mut self) {
        if !self.text.is_empty() {
            let text = std::mem::take(&mut self.text);
            self.spans.push(Span::styled(text, self.text_style));
        }
    }

    /// Adds the current row to the done rows.
    fn push_row(&mut self) {
        self.end_span();
        let spans = std::mem::take(&mut self.spans);
        self.done.push(Line::from(spans).style(self.style));
    }

    /// Ends the current row, or drops its spaces when it holds only spaces, and starts the next
    /// with [`Rows::hang`] spaces.
    fn next_row(&mut self) {
        if self.visible {
            self.push_row();
        } else {
            self.spans.clear();
            self.text.clear();
        }
        if self.hang > 0 {
            self.spans.push(Span::raw(" ".repeat(self.hang)));
        }
        self.used = self.hang;
        self.visible = false;
    }

    /// The rows, with the current one unless it holds only spaces after another row.
    fn finish(mut self) -> Vec<Line<'static>> {
        if self.visible || self.done.is_empty() {
            self.push_row();
        }
        self.done
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::tui::theme;
    use crate::tui::view::line_cells;

    /// Text of a diff line, without control characters: letters, wide, combining and bidi
    /// characters, emoji with their selectors, joiners and skin tones, any printable text, or a
    /// long line.
    fn diff_text() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => "[a-z 가é\u{301}\u{202e}…]{0,40}",
            2 => "[a ❤⌚👨\u{FE0E}\u{FE0F}\u{200D}\u{1F3FB}\u{644}\u{627}]{0,20}",
            1 => "\\PC{0,20}",
            1 => "[a가]{0,200}",
        ]
    }

    /// Text of a note: words of letters, wide and combining characters and emoji, spaces, any
    /// printable text, or one long word.
    fn note_text() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => "[a-z 가é\u{301}❤\u{FE0F}\u{200D}]{0,80}",
            1 => "\\PC{0,40}",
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
                prop_assert_eq!(line_cells(&fitted), width, "{:?} -> {:?}", line, fitted);
            }
        }

        #[test]
        fn wrapped_rows_fit_and_keep_every_grapheme_but_dropped_spaces(
            text in note_text(),
            width in 1..60usize,
            hang in 0..5usize,
        ) {
            let rows = wrap(Line::raw(text.clone()), width, hang);
            let start = if hang + 2 > width { 0 } else { hang };
            for row in &rows {
                let marks: Vec<usize> = row
                    .styled_graphemes(Style::default())
                    .filter(|grapheme| grapheme.symbol != " ")
                    .map(|grapheme| symbol_cells(grapheme.symbol))
                    .collect();
                let too_wide_alone = matches!(marks[..], [one] if start + one > width);
                prop_assert!(
                    line_cells(row) <= width || too_wide_alone,
                    "{:?} in {} cells",
                    row,
                    width
                );
            }
            let kept: String = rows.iter().map(ToString::to_string).collect();
            prop_assert_eq!(kept.replace(' ', ""), text.replace(' ', ""));
        }
    }
}

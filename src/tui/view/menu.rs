use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::tui::app::MenuItem;
use crate::tui::theme::Theme;
use crate::tui::view::Page;

pub(super) fn page(selected: MenuItem, theme: &Theme) -> Page {
    let mut spans = vec![Span::raw("› ")];
    for item in MenuItem::ALL {
        let style = if item == selected {
            theme.selected
        } else {
            Style::new()
        };
        spans.push(Span::styled(format!(" {} ", item.label()), style));
        spans.push(Span::raw("  "));
    }
    let mut page = Page {
        keys: &[
            ("←/→", "move"),
            ("Enter", "choose"),
            ("s", "Sync"),
            ("f", "Files"),
            ("o", "Settings"),
            ("q", "Quit"),
        ],
        ..Page::default()
    };
    page.row(Line::from(spans));
    page.description(selected.description());
    page
}

use ratatui::text::Line;

use crate::tui::view::Page;

pub(super) fn page(label: &'static str) -> Page {
    let mut page = Page::default();
    page.row(Line::raw(label));
    page
}

pub(super) fn stopped_page() -> Page {
    Page {
        keys: &[("r", "try again"), ("q", "quit")],
        ..Page::default()
    }
}

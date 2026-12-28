use ratatui::text::Line;

use crate::tui::view::Page;

pub(super) fn page(label: &'static str, offers_forced_quit: bool) -> Page {
    let mut page = Page::default();
    page.row(Line::raw(label));
    if offers_forced_quit {
        page.keys = &[("Ctrl-C", "twice to quit now")];
    }
    page
}

pub(super) fn stopped_page() -> Page {
    Page {
        keys: &[("r", "try again"), ("q", "quit")],
        ..Page::default()
    }
}

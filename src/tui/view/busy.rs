use ratatui::style::Style;

use crate::tui::theme;
use crate::tui::view::Page;

pub(super) fn page(label: &str, quitting: bool) -> Page {
    let mut page = Page::default();
    page.body(label, Style::new());
    if quitting {
        page.body(
            "kumo quits when this step ends. Press Ctrl-C again to quit now.",
            theme::HINT,
        );
    }
    page
}

pub(super) fn stopped() -> Page {
    let mut page = Page {
        keys: "r try again · q quit",
        ..Page::default()
    };
    page.body("kumo cannot open the data repository.", theme::ERROR);
    page
}

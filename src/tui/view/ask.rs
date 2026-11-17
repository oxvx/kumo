use ratatui::text::Line;

use crate::tui::app::{Ask, masked};
use crate::tui::theme;
use crate::tui::view::Page;

pub(super) fn page(ask: &Ask) -> Page {
    let mut page = Page {
        keys: &[("Enter", "continue"), ("Esc", "cancel")],
        ..Page::default()
    };
    match ask {
        Ask::Passphrase { input } => page.field("Passphrase", &masked(input), "", true),
        Ask::NewPassphrase {
            first,
            second,
            confirming,
        } => {
            page.field("New passphrase", &masked(first), "", !confirming);
            if *confirming {
                page.field("Again", &masked(second), "", true);
            }
        }
        Ask::Confirm => {
            page.row(Line::styled("Sync these changes? (y/n)", theme::TITLE));
            page.keys = &[("y/Enter", "sync"), ("n/Esc", "cancel")];
        }
    }
    page
}

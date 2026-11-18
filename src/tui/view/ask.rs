use ratatui::text::{Line, Span};

use crate::tui::app::Ask;
use crate::tui::theme::Theme;
use crate::tui::view::Page;
use crate::tui::wording::{MINE_LABEL, SYNC_QUESTION, THEIRS_LABEL, masked};

pub(super) fn page(ask: &Ask, theme: &Theme) -> Page {
    let mut page = Page {
        keys: &[("Enter", "continue"), ("Esc", "cancel")],
        ..Page::default()
    };
    match ask {
        Ask::Passphrase { input } => page.field("Passphrase", &masked(input), "", true, theme),
        Ask::NewPassphrase {
            first,
            second,
            confirming,
        } => {
            page.field("New passphrase", &masked(first), "", !confirming, theme);
            if *confirming {
                page.field("Again", &masked(second), "", true, theme);
            }
        }
        Ask::Confirm => {
            page.row(Line::styled(format!("{SYNC_QUESTION} (y/n)"), theme.title));
            page.keys = &[("y/Enter", "sync"), ("n/Esc", "cancel")];
        }
        Ask::Choose { path } => {
            page.row(Line::from(vec![
                Span::styled("Keep which version of ", theme.title),
                Span::styled(path.to_string(), theme.value),
                Span::styled("?", theme.title),
            ]));
            page.description(
                "r copies this Mac's file to <file>.kumo-mine if it has unsynced edits.",
            );
            page.keys = &[("m", MINE_LABEL), ("r", THEIRS_LABEL), ("Esc", "cancel")];
        }
    }
    page
}

use ratatui::text::{Line, Span};

use crate::sync::ConflictKind;
use crate::tui::app::Ask;
use crate::tui::theme::Theme;
use crate::tui::view::Page;
use crate::tui::wording::{MINE_LABEL, REMOTE_LABEL, SYNC_QUESTION, SYNCED_LABEL, masked};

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
        Ask::Choose { path, kind } => {
            page.row(Line::from(vec![
                Span::styled("Keep which version of ", theme.title),
                Span::styled(path.to_string(), theme.value),
                Span::styled("?", theme.title),
            ]));
            match kind {
                ConflictKind::Repository => {
                    page.description(
                        "r copies this Mac's file to <file>.kumo-mine if it has unsynced edits.",
                    );
                    page.keys = &[("m", MINE_LABEL), ("r", REMOTE_LABEL), ("Esc", "cancel")];
                }
                ConflictKind::Home => {
                    page.description(
                        "r saves this Mac's file as <file>.kumo-mine before replacing it.",
                    );
                    page.keys = &[("m", MINE_LABEL), ("r", SYNCED_LABEL), ("Esc", "cancel")];
                }
            }
        }
    }
    page
}

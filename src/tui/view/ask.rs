use ratatui::text::{Line, Span};

use crate::sync::ConflictKind;
use crate::tui::app::Ask;
use crate::tui::theme::Theme;
use crate::tui::view::Page;
use crate::tui::wording::{
    MINE_LABEL, REMOTE_LABEL, REMOVE_QUESTION, SYNC_QUESTION, SYNCED_LABEL, masked,
};

/// The description of a conflict question: what choosing the other side does to the home file.
const REPLACE_BACKS_UP: &str = "r backs up this Mac's file if it replaces it.";

/// [`REPLACE_BACKS_UP`] for a file this machine syncs for the first time.
const FIRST_SYNC_BACKS_UP: &str = "First sync of this file on this Mac; r backs up its content.";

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
        Ask::RemoveFiles => {
            page.row(Line::styled(
                format!("{REMOVE_QUESTION} (y/n)"),
                theme.title,
            ));
            page.keys = &[("y", "remove and set up"), ("n/Esc", "cancel")];
        }
        Ask::Choose {
            path,
            kind,
            first_sync,
        } => {
            page.row(Line::from(vec![
                Span::styled("Keep which version of ", theme.title),
                Span::styled(path.to_string(), theme.value),
                Span::styled("?", theme.title),
            ]));
            page.description(if *first_sync {
                FIRST_SYNC_BACKS_UP
            } else {
                REPLACE_BACKS_UP
            });
            page.keys = match kind {
                ConflictKind::Repository => {
                    &[("m", MINE_LABEL), ("r", REMOTE_LABEL), ("Esc", "cancel")]
                }
                ConflictKind::Home => &[("m", MINE_LABEL), ("r", SYNCED_LABEL), ("Esc", "cancel")],
            };
        }
    }
    page
}

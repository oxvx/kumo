//! Text the screens and notes show, kept in one place.

use crate::fs::home::HomePath;
use crate::ops::files::Refusal;
use crate::sync::Choice;
use crate::tui::input::SecretInput;

/// The question asked before a sync moves any file.
pub(crate) const SYNC_QUESTION: &str = "Sync these changes?";

/// The question asked before applying the marked files.
pub(crate) const APPLY_QUESTION: &str = "Apply these changes?";

/// The label shown while a sync runs.
pub(crate) const SYNCING: &str = "Syncing…";

/// The side [`Choice::Mine`] keeps.
pub(crate) const MINE_LABEL: &str = "this Mac";

/// The side [`Choice::Theirs`] keeps.
pub(crate) const THEIRS_LABEL: &str = "the remote";

/// The side `choice` keeps: [`MINE_LABEL`] or [`THEIRS_LABEL`].
pub(crate) fn choice_label(choice: Choice) -> &'static str {
    choice.pick(MINE_LABEL, THEIRS_LABEL)
}

/// `1 file`, `2 files`.
pub(crate) fn count(n: impl TryInto<u64>, noun: &str) -> String {
    match n.try_into().unwrap_or(u64::MAX) {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

/// One `•` for each character of `input`.
pub(crate) fn masked(input: &SecretInput) -> String {
    "•".repeat(input.chars())
}

/// Why a file cannot be added, in a few words for the Files list.
pub(crate) fn refusal_label(refusal: &Refusal) -> &'static str {
    match refusal {
        Refusal::NotAFile => "not a file",
        Refusal::TooLarge { .. } => "too large",
        Refusal::InDataRepository => "in ~/.kumo",
        Refusal::Other(_) => "unreadable",
    }
}

/// Why the file at `path` cannot be added, as a sentence for a note.
pub(crate) fn refusal_sentence(path: &HomePath, refusal: &Refusal) -> String {
    match refusal {
        Refusal::NotAFile => format!("{path} is not a regular file."),
        Refusal::TooLarge { limit } => {
            format!("{path} is larger than {} MiB.", limit / (1024 * 1024))
        }
        Refusal::InDataRepository => format!("{path} points into ~/.kumo."),
        Refusal::Other(message) => format!("{path} cannot be read: {message}."),
    }
}

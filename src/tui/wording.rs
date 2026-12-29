//! Text the screens and notes show, kept in one place.

use crate::config::Appearance;
use crate::fs::home::HomePath;
use crate::ops::files::Refusal;
use crate::sync::{Choice, ConflictKind};
use crate::tui::input::{MAX_TEXT_CHARS, SECRET_BYTES, SecretInput};

/// The question asked before a sync moves any file.
pub(crate) const SYNC_QUESTION: &str = "Sync these changes?";

/// The question asked before applying the marked files.
pub(crate) const APPLY_QUESTION: &str = "Apply these changes?";

/// The question asked before changing the encryption of a tracked file.
pub(crate) const CONVERT_QUESTION: &str = "Change the encryption of this file?";

/// The question asked before removing the files of a new repository.
pub(crate) const REMOVE_QUESTION: &str = "Remove these files and set up kumo?";

/// The label shown while a sync runs.
pub(crate) const SYNCING: &str = "Syncing…";

/// The side [`Choice::Mine`] keeps, in either kind of conflict.
pub(crate) const MINE_LABEL: &str = "this Mac";

/// The side [`Choice::Theirs`] keeps in a [`ConflictKind::Repository`] conflict.
pub(crate) const REMOTE_LABEL: &str = "the remote";

/// The side [`Choice::Theirs`] keeps in a [`ConflictKind::Home`] conflict: the content the merge
/// gives, which may come from this Mac or the remote.
pub(crate) const SYNCED_LABEL: &str = "the synced version";

/// The side `choice` keeps in a conflict of `kind`: [`MINE_LABEL`] for [`Choice::Mine`];
/// [`REMOTE_LABEL`] or [`SYNCED_LABEL`] for [`Choice::Theirs`].
pub(crate) fn choice_label(kind: ConflictKind, choice: Choice) -> &'static str {
    let theirs = match kind {
        ConflictKind::Repository => REMOTE_LABEL,
        ConflictKind::Home => SYNCED_LABEL,
    };
    choice.pick(MINE_LABEL, theirs)
}

/// What follows the path on a confirmation's forget line when the home file differs from the
/// content of the last sync.
pub(crate) const FORGET_EDITED_NOTE: &str = "; this Mac's changes since the last sync are not sent";

/// The themes in the order the theme pickers list them.
pub(crate) const THEMES: [Appearance; 3] =
    [Appearance::Dark, Appearance::Light, Appearance::Terminal];

pub(crate) fn theme_label(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Dark => "Dark",
        Appearance::Light => "Light",
        Appearance::Terminal => "Terminal",
    }
}

/// `1 file`, `2 files`.
pub(crate) fn count(n: impl TryInto<u64>, noun: &str) -> String {
    match n.try_into().unwrap_or(u64::MAX) {
        1 => format!("1 {noun}"),
        n => format!("{n} {noun}s"),
    }
}

/// `1 value encrypted`, `2 values encrypted`.
pub(crate) fn values_encrypted(n: usize) -> String {
    format!("{} encrypted", count(n, "value"))
}

/// The note after a paste into a text field was cut at its limit.
pub(crate) fn text_paste_cut() -> String {
    format!("Only part of the paste was kept: a field holds up to {MAX_TEXT_CHARS} characters.")
}

/// The note after a paste into a passphrase was cut at its limit.
pub(crate) fn secret_paste_cut() -> String {
    format!("Only part of the paste was kept: a passphrase holds up to {SECRET_BYTES} bytes.")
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

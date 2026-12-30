//! What the notes tell the user about an error, the result of a job, a plan, the marked files and
//! a conflict.

use std::error::Error as _;
use std::path::Path;

use super::files::{Item, unencrypted_secrets};
use super::{Note, diff};
use crate::data::KUMO_PATHS;
use crate::data::entry::Encryption;
use crate::error::{first_three, printable};
use crate::fs::home::HomePath;
use crate::ops::convert::{Converted, Inspection};
use crate::ops::files::{Applied, FileState, Scan, Variable, Variables};
use crate::sync::safety::{Commented, SecretWarning};
use crate::sync::{
    BackupReport, Choice, Conflict, ConflictKind, Exposed, Incoming, Merged, Resolved, SyncFailure,
    SyncOutcome, SyncPlan, Weakened,
};
use crate::tui::wording::{
    FORGET_EDITED_NOTE, choice_label, count, refusal_sentence, values_encrypted,
};
use crate::{Error, Source};

/// The cells the kind of each line of a plan takes, so the paths after it line up.
const PLAN_LABEL_CELLS: usize = 8;

/// [`Paths::backups`](crate::env::Paths::backups) as the user finds it from the home directory.
const BACKUPS_DIR: &str = "~/.kumo/backups";

/// The cells the kind of each line of the marked files takes, so the paths after it line up.
const CHANGE_LABEL_CELLS: usize = 14;

/// Stderr lines of ssh that mean it would have had to ask on the terminal.
const SSH_REFUSALS: [&str; 2] = [
    "Permission denied (publickey",
    "Host key verification failed",
];

const SSH_HINT: &str = "kumo cannot ask for an SSH key passphrase or confirm a host key. Add your \
                        key to ssh-agent (ssh-add --apple-use-keychain), or connect to the host \
                        once in a terminal, then try again.";

/// The hint for a lock file in the data repository that stops git. git's message names the file.
const LOCK_HINT: &str = "Check that no other git command is running in ~/.kumo/repo, delete the \
                         .lock file named above, then try again.";

/// The hint for a clone, ls-remote, fetch or push that failed for a reason no other hint covers,
/// worded for a sync; [`Report::from_first_run_error`] replaces it.
const NETWORK_HINT: &str = "Check your network and the remote, then sync again. To change the \
                            URL: git -C ~/.kumo/repo remote set-url origin <url>";

/// [`NETWORK_HINT`] in a first run.
const FIRST_RUN_NETWORK_HINT: &str = "Check the remote URL and your network, then try again.";

/// Stderr lines of git that mean it would have had to ask for a user name or password.
const CREDENTIAL_PROMPTS: [&str; 2] = ["could not read Username", "could not read Password"];

const CREDENTIALS_HINT: &str = "kumo cannot ask for a user name or token; store yours with gh \
                                auth login and gh auth setup-git, then try again.";

const AUTH_FAILED_HINT: &str = "Update the credentials git has stored for the remote, for example \
                                with gh auth login, then try again.";

/// Stderr lines of git that mean the credentials cannot write to the remote repository.
const WRITE_REFUSALS: [&str; 3] = [
    "returned error: 403",
    "Permission to ",
    "marked as read only",
];

const NO_WRITE_HINT: &str = "These credentials cannot write to the remote repository. Give them \
                             write access, then try again.";

/// The hint for a remote repository that does not exist or that the account cannot reach, in a
/// sync.
const NOT_FOUND_HINT: &str = "Check that your account can reach the repository. To change the \
                              URL: git -C ~/.kumo/repo remote set-url origin <url>";

/// [`NOT_FOUND_HINT`] in a first run.
const FIRST_RUN_NOT_FOUND_HINT: &str =
    "Check the URL and that your account can reach the repository, then try again.";

const NO_ORIGIN_HINT: &str =
    "Add the remote with git -C ~/.kumo/repo remote add origin <url>, then sync again.";

const PUSH_REFUSED_HINT: &str = "Check why the remote refuses pushes, such as its hooks or branch \
                                 protection. The changes stay committed on this Mac; sync again \
                                 once the remote accepts pushes.";

/// [`PUSH_REFUSED_HINT`] for a first run.
const FIRST_RUN_PUSH_REFUSED_HINT: &str = "Nothing was changed. Check why the remote refuses \
                                           pushes, such as its hooks or branch protection, then \
                                           try again.";

const MERGE_HINT: &str = "kumo merges only the files it tracks. Merge the remote with git in a \
                          terminal in ~/.kumo/repo, then sync again.";

const CANNOT_ENCODE_HINT: &str = "Fix the file, or choose another encryption for it in Files.";

/// A hint for a commit from the remote: `Nothing was changed.`, `why`, then how to undo the commit,
/// which is on the remote and not in `~/.kumo/repo`.
macro_rules! undo_on_the_remote {
    ($why:literal) => {
        concat!(
            "Nothing was changed. ",
            $why,
            " Undo it on the remote: clone the remote elsewhere, git revert the commit and push."
        )
    };
}

/// The hint for a commit from the remote with other files at the top of the data repository.
const REMOTE_TOP_LEVEL_HINT: &str =
    undo_on_the_remote!("The data repository must hold no other files.");

/// What git writes when the objects a fetch or a clone receives fail `transfer.fsckObjects`.
const FSCK_ERROR: &str = "fsck error";

/// What git writes when it cannot store the objects a fetch or a clone receives: when an item's
/// mode does not match the type of its object, and also when the transfer stopped, which one of
/// [`TRANSFER_FAILURES`] then tells.
const INDEX_PACK_FAILED: &str = "index-pack failed";

/// What git writes when a transfer stopped before all its objects arrived or could be written.
const TRANSFER_FAILURES: [&str; 4] = [
    "early EOF",
    "unexpected disconnect",
    "RPC failed",
    "No space left on device",
];

/// The hint for a commit from the remote with files kumo does not write.
const REMOTE_LAYOUT_HINT: &str = undo_on_the_remote!("The remote has files kumo does not write.");

/// The hint for a commit from the remote past the limits of the data repository.
const REMOTE_LIMIT_HINT: &str = undo_on_the_remote!("The remote holds more than kumo can sync.");

/// The hint for a commit of this machine that fails the checks of the data repository.
const LOCAL_LAYOUT_HINT: &str = "Find the commit with git -C ~/.kumo/repo log, then undo it with \
                                 git -C ~/.kumo/repo revert <commit>.";

/// The hint for an entry, store or `kumo.toml` that does not read back, whether the commit that
/// changed it is on this machine or came from the remote.
const CORRUPT_HINT: &str = "Find the commit that changed it with git log, in ~/.kumo/repo or in a \
                            clone of the remote, then git revert it and push.";

/// The hint for the `kumo.toml` in the work tree of `~/.kumo/repo` when it does not read back,
/// whether the change to it is committed or not. Its commands must not bring commits of the remote
/// into `HEAD`.
const OPEN_CORRUPT_HINT: &str = "Run git -C ~/.kumo/repo checkout HEAD -- kumo.toml to undo \
                                 uncommitted changes, then try again. If it still fails after \
                                 that, find the newest commit listed by \
                                 git -C ~/.kumo/repo log --first-parent -- kumo.toml, remove it \
                                 and every later commit from this Mac with \
                                 git -C ~/.kumo/repo reset --keep <commit>~1, then try again.";

const UNSUPPORTED_FORMAT_HINT: &str = "Choose Update in the menu, then try again.";

/// [`UNSUPPORTED_FORMAT_HINT`] when the data repository cannot be opened.
const OPEN_UNSUPPORTED_FORMAT_HINT: &str = "Press u to update kumo.";

/// [`UNSUPPORTED_FORMAT_HINT`] on the first run, followed by [`INSTALL_COMMAND`].
const FIRST_RUN_UNSUPPORTED_FORMAT_HINT: &str =
    "Quit kumo and start it again after installing the latest one with this command:";

/// The hint for a remote of the first run without kumo data.
const NEW_REPOSITORY_HINT: &str = "Use a repository with no commits, or a new one with one \
                                   branch, no tags and only README.md, LICENSE or .gitignore in \
                                   its history.";

/// The warning when whether the remote is public could not be checked.
pub(super) const VISIBILITY_UNKNOWN: &str =
    "kumo could not check whether the remote is private. Make sure that it is.";

/// The command that installs the latest kumo without the running one.
pub(super) const INSTALL_COMMAND: &str =
    "curl -fsSL https://raw.githubusercontent.com/oxvx/kumo/main/install.sh | sh";

/// The hint for a change that would take the data repository past its limits.
const LIMIT_HINT: &str = "Nothing was changed. Track fewer files, then try again.";

/// The hint for [`Error::EntryFileTooLarge`].
const ENTRY_FILE_HINT: &str = "Nothing was changed. Choose fewer variables to encrypt, then try \
                               again.";

/// The hint for [`Error::EncodedTooLarge`].
const ENCODED_HINT: &str = "Nothing was changed. Encrypt the whole file instead of its values, \
                            then try again.";

/// The hint for a merge base that fails the checks of the data repository.
const MERGE_BASE_HINT: &str = "An earlier commit that this Mac and the remote share has files \
                               kumo does not write; fix the history with git in ~/.kumo/repo or \
                               on the remote.";

/// The hint for [`Error::RemoteKeyChanged`].
const REMOTE_KEY_HINT: &str = undo_on_the_remote!("kumo cannot follow a key changed in kumo.toml.");

/// What a cancelled first run, sync, apply of the files or change of an encryption tells the user.
pub(crate) const CANCELLED: &str = "Cancelled. Nothing was changed.";

/// The warning of a sync plan when the remote has no branches.
const EMPTY_REMOTE: &str = "The remote is empty. Sync pushes every commit of this Mac again, with \
                            earlier versions of its files. Make sure that the remote is private.";

/// What Sync does after one file is committed.
const COMMITTED_HINT: &str = "It is committed on this Mac. Sync sends it to the remote.";

/// A message with optional detail lines, warnings and a hint on what to do next.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Report {
    pub(crate) message: String,
    pub(crate) details: Vec<String>,
    pub(crate) warnings: Vec<String>,
    pub(crate) hint: Option<&'static str>,
    /// Whether the job failed, as opposed to ending as asked.
    pub(crate) failed: bool,
}

impl Report {
    fn done(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            details: Vec::new(),
            warnings: Vec::new(),
            hint: None,
            failed: false,
        }
    }

    /// The error's message, the messages of its sources and a hint for errors the user can fix.
    pub(crate) fn from_error(error: &Error) -> Self {
        let mut details = Vec::new();
        let mut source = error.source();
        while let Some(cause) = source {
            details.push(printable(&cause.to_string()));
            source = cause.source();
        }
        if let Error::SealedKeyConflict { add_again } = error {
            details.extend(add_again.iter().map(|path| format!("Add again: {path}")));
        }
        Self {
            message: error.to_string(),
            details,
            warnings: Vec::new(),
            hint: hint(error),
            failed: true,
        }
    }

    /// [`Report::from_error`] for a data repository that cannot be opened. Of its files, opening
    /// reads only the `kumo.toml` in the work tree.
    pub(crate) fn from_open_error(error: &Error) -> Self {
        let mut report = Self::from_error(error);
        report.hint = report.hint.map(|hint| match hint {
            CORRUPT_HINT => OPEN_CORRUPT_HINT,
            UNSUPPORTED_FORMAT_HINT => OPEN_UNSUPPORTED_FORMAT_HINT,
            hint => hint,
        });
        report
    }

    /// [`Report::from_error`] for a failed first run.
    pub(crate) fn from_first_run_error(error: &Error) -> Self {
        let mut report = Self::from_error(error);
        if matches!(error, Error::PushRejected) {
            "the remote changed while kumo was setting it up".clone_into(&mut report.message);
            report.hint = Some("kumo changed nothing. Try again.");
        }
        if matches!(error, Error::NotADataRepo) {
            report.hint = Some(NEW_REPOSITORY_HINT);
        }
        report.hint = report.hint.map(|hint| match hint {
            PUSH_REFUSED_HINT => FIRST_RUN_PUSH_REFUSED_HINT,
            NETWORK_HINT => FIRST_RUN_NETWORK_HINT,
            NOT_FOUND_HINT => FIRST_RUN_NOT_FOUND_HINT,
            UNSUPPORTED_FORMAT_HINT => FIRST_RUN_UNSUPPORTED_FORMAT_HINT,
            hint => hint,
        });
        report
    }

    /// [`Report::from_error`] for a failed sync, with the folder it backed up home files in.
    pub(crate) fn from_sync_failure(failure: &SyncFailure) -> Self {
        let mut report = Self::from_error(&failure.error);
        report
            .details
            .extend(failure.backups.as_ref().map(backed_up));
        report
    }

    pub(crate) fn from_sync(outcome: &SyncOutcome) -> Self {
        match outcome {
            SyncOutcome::UpToDate => Self::done("Already up to date."),
            SyncOutcome::Cancelled => Self::done(CANCELLED),
            SyncOutcome::Synced { plan, backups } => {
                let mut report = Self::done("Synced.");
                let [sent, received, forgot] = unresolved(plan);
                let details = &mut report.details;
                details.extend(sent.iter().map(|path| format!("Sent {path}")));
                details.extend(
                    received
                        .iter()
                        .map(|path| format!("Received {path}{}", incoming_note(plan, path))),
                );
                details.extend(forgot.iter().map(|path| format!("Forgot {path}")));
                details.extend(
                    plan.resolved
                        .iter()
                        .map(|resolved| report_resolution(plan, resolved)),
                );
                details.extend(plan.merged.iter().map(|Merged { path, .. }| {
                    format!("Merged {path}{}", incoming_note(plan, path))
                }));
                details.extend(
                    plan.tracked_again
                        .iter()
                        .map(|path| format!("Tracked {path} again")),
                );
                details.extend(backups.as_ref().map(backed_up));
                report.warnings = plan_warnings(plan, "now");
                report
            }
            SyncOutcome::NonEntryConflict => Self {
                message: "git could not merge the remote. The merge was undone and nothing was \
                          pushed."
                    .to_owned(),
                details: Vec::new(),
                warnings: Vec::new(),
                hint: Some(MERGE_HINT),
                failed: true,
            },
        }
    }

    /// What applying the files did: one path is named, more are counted and listed.
    pub(crate) fn applied(applied: &Applied) -> Self {
        let added: Vec<&HomePath> = applied.added.iter().map(|added| &added.path).collect();
        let untracked: Vec<&HomePath> = applied.untracked.iter().collect();
        let named = |paths: &[&HomePath]| match paths {
            [path] => path.to_string(),
            _ => count(paths.len(), "file"),
        };
        let message = match (added.is_empty(), untracked.is_empty()) {
            (false, true) => format!("Added {}.", named(&added)),
            (true, _) => format!("Stopped tracking {}.", named(&untracked)),
            (false, false) => format!(
                "Added {} and stopped tracking {}.",
                named(&added),
                named(&untracked)
            ),
        };
        let mut report = Self::done(&message);
        if added.len() + untracked.len() > 1 {
            report
                .details
                .extend(added.iter().map(|path| format!("Added {path}")));
            report.details.extend(
                untracked
                    .iter()
                    .map(|path| format!("Stopped tracking {path}")),
            );
        }
        report.hint = Some(match (added.len(), untracked.len()) {
            (1, 0) => COMMITTED_HINT,
            (_, 0) => "They are committed on this Mac. Sync sends them to the remote.",
            (0, 1) => {
                "It stays in your home directory. After Sync, your other Macs stop syncing it and \
                 keep their copies."
            }
            (0, _) => {
                "They stay in your home directory. After Sync, your other Macs stop syncing them \
                 and keep their copies."
            }
            _ => {
                "The changes are committed on this Mac. Sync sends them to the remote; the files \
                 you stopped tracking stay in your home directory."
            }
        });
        report
    }

    /// What changing the encryption of one file did.
    pub(crate) fn converted(converted: &Converted) -> Self {
        let mut report = Self::done(&format!("Changed the encryption of {}.", converted.path));
        report
            .details
            .push(format!("Now {}", encryption_label(&converted.to)));
        report.hint = Some(COMMITTED_HINT);
        report
    }

    /// The message, then the details, the warnings and the hint.
    pub(super) fn into_notes(self) -> Vec<Note> {
        let mut notes = vec![if self.failed {
            Note::Failed(self.message)
        } else {
            Note::Done(self.message)
        }];
        notes.extend(self.details.into_iter().map(Note::Detail));
        notes.extend(self.warnings.into_iter().map(Note::Warning));
        notes.extend(self.hint.map(Note::Hint));
        notes
    }
}

/// The counts and paths of `plan` when it moves, resolves, merges or tracks again any file, with a
/// note on each forgotten file edited on this machine, the resolved, the merged and then the
/// entries tracked again following the other paths, then its warnings, then the commits it pushes
/// and pulls when there are any, or [`EMPTY_REMOTE`] when the remote has no branches, then a hint
/// when any entry is forgotten.
pub(super) fn plan_notes(plan: &SyncPlan) -> Vec<Note> {
    let mut notes = Vec::new();
    let [send, receive, forget] = unresolved(plan);
    let forgotten = plan.resolved.iter().filter(|r| r.removed).count();
    let kept = plan.resolved.len() - forgotten;
    let any_forget = !forget.is_empty() || forgotten > 0;
    let moves = !(send.is_empty() && receive.is_empty() && forget.is_empty());
    let tracked_again = &plan.tracked_again;
    if moves || !plan.resolved.is_empty() || !plan.merged.is_empty() || !tracked_again.is_empty() {
        let mut counts = vec![
            format!("{} send", send.len()),
            format!("{} receive", receive.len()),
            format!("{} forget", forget.len() + forgotten),
        ];
        if kept > 0 {
            counts.push(format!("{kept} keep"));
        }
        if !plan.merged.is_empty() {
            counts.push(format!("{} merge", plan.merged.len()));
        }
        if !tracked_again.is_empty() {
            counts.push(format!("{} track again", tracked_again.len()));
        }
        notes.push(Note::Info(counts.join(" · ")));
        for (kind, paths) in [("send", send), ("receive", receive), ("forget", forget)] {
            for path in paths {
                let note = match kind {
                    "receive" => incoming_note(plan, path),
                    "forget" if plan.forget_edited.contains(path) => FORGET_EDITED_NOTE.to_owned(),
                    _ => String::new(),
                };
                notes.push(Note::Detail(format!(
                    "{kind:<PLAN_LABEL_CELLS$}{path}{note}"
                )));
            }
        }
        for resolved in &plan.resolved {
            notes.push(Note::Detail(plan_resolution(plan, resolved)));
        }
        for Merged { path, kind } in &plan.merged {
            let side = choice_label(*kind, Choice::Theirs);
            let note = incoming_note(plan, path);
            notes.push(Note::Detail(format!(
                "{:<PLAN_LABEL_CELLS$}{path}: edits from this Mac and {side} combined{note}",
                "merge"
            )));
        }
        for path in tracked_again {
            notes.push(Note::Detail(format!(
                "{:<PLAN_LABEL_CELLS$}{path} again; this Mac's file already matches",
                "track"
            )));
        }
    }
    let warnings = plan_warnings(plan, "after Sync");
    notes.extend(warnings.into_iter().map(Note::Warning));
    match plan.divergence {
        Some(divergence) if divergence.ahead == 0 && divergence.behind == 0 => {}
        Some(divergence) => notes.push(Note::Info(format!(
            "{} to push · {} to pull",
            count(divergence.ahead, "commit"),
            count(divergence.behind, "commit")
        ))),
        None => notes.push(Note::Warning(EMPTY_REMOTE.to_owned())),
    }
    if any_forget {
        notes.push(Note::Hint(
            "Forgotten entries are no longer synced; their files stay.",
        ));
    }
    notes
}

/// The warnings of a sync plan: for each entry whose encryption `plan` weakens, then for each file
/// it sends that leaves secrets readable on the remote, with `when` the remote can read them, such
/// as `after Sync`.
fn plan_warnings(plan: &SyncPlan, when: &str) -> Vec<String> {
    let weakened = plan.weakened.iter().map(weakened_sentence);
    let exposed = plan
        .exposed
        .iter()
        .flat_map(|exposed| exposed_warnings(exposed, when));
    weakened.chain(exposed).collect()
}

/// That a sync plan weakens the encryption of an entry: for values encryption that drops values,
/// those values, else both encryptions.
fn weakened_sentence(weakened: &Weakened) -> String {
    let path = &weakened.path;
    match (&weakened.before, &weakened.after) {
        (Encryption::Values(before), Encryption::Values(after)) => format!(
            "Encryption weakened: the values of {} in {path} are no longer encrypted.",
            named(&missing_from(before.identifiers(), &after.identifiers()))
        ),
        (before, after) => format!(
            "Encryption weakened: {path}, {} → {}.",
            encryption_label(before),
            encryption_label(after)
        ),
    }
}

/// The warnings for a file a sync plan sends that leaves secrets readable on the remote `when`: a
/// private key, names that look like secrets, and names of commented-out values, at most three of
/// each named.
fn exposed_warnings(exposed: &Exposed, when: &str) -> Vec<String> {
    let Exposed { path, warning } = exposed;
    let mut warnings = Vec::new();
    if warning.private_key {
        warnings.push(format!(
            "{path} holds a private key that is not encrypted. Anyone who can read the remote can \
             read it {when}."
        ));
    }
    if !warning.names.is_empty() {
        warnings.push(format!(
            "The values of {} in {path} look secret and are not encrypted. Anyone who can read \
             the remote can read them {when}.",
            named(&warning.names)
        ));
    }
    if !warning.commented.is_empty() {
        warnings.push(format!(
            "{path} has commented-out values of {}. Comments are not encrypted, so anyone who can \
             read the remote can read them {when}.",
            named(&warning.commented.names())
        ));
    }
    warnings
}

/// The counts of the marked `items`, a line for each, a warning for each file added without
/// encryption that looks like it holds secrets and for each added with values encryption that
/// leaves something that looks secret not encrypted, and hints.
pub(super) fn changes_notes(items: &[Item]) -> Vec<Note> {
    let adding = items.iter().filter(|item| item.adding()).count();
    let untracking = items.iter().filter(|item| item.untracking()).count();
    let counts: Vec<String> = [(adding, "add"), (untracking, "stop tracking")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, kind)| format!("{n} {kind}"))
        .collect();
    let mut notes = vec![Note::Info(counts.join(" · "))];
    for item in items {
        let path = &item.row.path;
        if item.untracking() {
            notes.push(Note::Detail(format!(
                "{:<CHANGE_LABEL_CELLS$}{path}",
                "stop tracking"
            )));
        } else if item.adding() {
            let encryption = match &item.encryption {
                Encryption::None => ", not encrypted".to_owned(),
                Encryption::Values(secrets) => {
                    let names = secrets.identifiers();
                    format!(", {}: {}", values_encrypted(names.len()), named(&names))
                }
                Encryption::File => String::new(),
            };
            notes.push(Note::Detail(format!(
                "{:<CHANGE_LABEL_CELLS$}{path}{encryption}",
                "add"
            )));
        }
    }
    let (mut warned_none, mut warned_values) = (false, false);
    for item in items.iter().filter(|item| item.adding()) {
        let path = &item.row.path;
        let texts = match (&item.encryption, &item.row.state) {
            (Encryption::None, FileState::Addable(scan)) => secrets(path, &scan.warning),
            (Encryption::Values(_), _) => values_left(item),
            _ => Vec::new(),
        };
        if !texts.is_empty() {
            match item.encryption {
                Encryption::Values(_) => warned_values = true,
                _ => warned_none = true,
            }
        }
        notes.extend(texts.into_iter().map(Note::Warning));
    }
    if untracking > 0 {
        notes.push(Note::Hint(
            "Files you stop tracking stay in your home directory.",
        ));
    }
    if warned_none {
        notes.push(Note::Hint("To encrypt a file, answer n and press e on it."));
    }
    if warned_values {
        notes.push(Note::Hint(
            "To choose more values or encrypt the whole file, answer n and press e on it.",
        ));
    }
    notes
}

/// The line for changing the encryption of `inspection`'s file to `to`, then warnings, then hints:
/// that earlier commits keep the file as stored before when `to` encrypts more, and to sync the
/// other machines first. The warnings are those of [`weakened_warnings`], then, when `to` is
/// values encryption, those for what `to` leaves not encrypted: a private key, names that look like
/// secrets and commented-out values. Each name is warned about at most once.
pub(super) fn convert_notes(inspection: &Inspection, to: &Encryption) -> Vec<Note> {
    let Inspection {
        path,
        encryption: from,
        scan: Scan {
            warning,
            commented,
            variables,
        },
        ..
    } = inspection;
    let offered = variables.offered();
    let mut notes = vec![Note::Detail(format!(
        "{:<CHANGE_LABEL_CELLS$}{path}, {} → {}",
        "change",
        encryption_label(from),
        encryption_label(to)
    ))];
    let dropped = dropped_values(from, to, offered);
    let mut warnings = weakened_warnings(path, from, to, warning, &dropped);
    if let Encryption::Values(chosen) = to {
        let mut left = unencrypted_secrets(offered, chosen);
        let commented = commented.to_warn_about(&chosen.identifiers(), &left);
        left.retain(|name| !dropped.contains(name));
        warnings.extend(values_left_warnings(
            path,
            warning.private_key,
            &left,
            &commented,
        ));
    }
    notes.extend(warnings.into_iter().map(Note::Warning));
    if to.encrypts_beyond(from) {
        notes.push(Note::Hint(
            "Earlier commits in the remote still hold this file as it was stored before.",
        ));
    }
    notes.push(Note::Hint(
        "Sync first on your other Macs if they have edits to this file.",
    ));
    notes
}

/// The names of `offered` that values encryption `from` encrypts and values encryption `to` does
/// not, in their order in `from`. Empty unless both are values encryption.
fn dropped_values<'a>(from: &'a Encryption, to: &Encryption, offered: &[Variable]) -> Vec<&'a str> {
    let (Encryption::Values(old), Encryption::Values(new)) = (from, to) else {
        return Vec::new();
    };
    let mut dropped = missing_from(old.identifiers(), &new.identifiers());
    dropped.retain(|name| offered.iter().any(|variable| variable.name == *name));
    dropped
}

/// The warnings for what changing the file at `path` from `from` to `to` leaves not encrypted that
/// `from` encrypted. For no encryption, the warnings for secrets `warning` names, or that the file
/// will not be encrypted when it names none; for values encryption from file encryption, that only
/// the chosen values stay encrypted; and for values encryption from values encryption, that the
/// values of `dropped` will not be encrypted.
fn weakened_warnings(
    path: &HomePath,
    from: &Encryption,
    to: &Encryption,
    warning: &SecretWarning,
    dropped: &[&str],
) -> Vec<String> {
    match (from, to) {
        (Encryption::None, _) | (_, Encryption::File) => Vec::new(),
        (_, Encryption::None) => {
            let secrets = secrets(path, warning);
            if secrets.is_empty() {
                vec![format!(
                    "{path} will not be encrypted. Anyone who can read the remote can read it \
                     after Sync."
                )]
            } else {
                secrets
            }
        }
        (Encryption::File, Encryption::Values(_)) => vec![format!(
            "Only the chosen values of {path} stay encrypted. Anyone who can read the remote can \
             read the rest after Sync."
        )],
        (Encryption::Values(_), Encryption::Values(_)) if dropped.is_empty() => Vec::new(),
        (Encryption::Values(_), Encryption::Values(_)) => vec![format!(
            "The values of {} in {path} will not be encrypted. Anyone who can read the remote can \
             read them after Sync.",
            named(dropped)
        )],
    }
}

/// Why values encryption cannot be chosen for the file at `path` whose content has `variables`.
pub(super) fn no_values(path: &HomePath, variables: &Variables) -> String {
    match variables {
        Variables::NotUtf8 => format!("{path} is not text, so its values cannot be encrypted."),
        Variables::Unparseable { line } => {
            format!("Line {line} of {path} is not NAME=value, so its values cannot be encrypted.")
        }
        Variables::Offered(_) => format!("{path} has no values that can be encrypted."),
    }
}

/// That the file at `path` already has `encryption`.
pub(super) fn already(path: &HomePath, encryption: &Encryption) -> String {
    format!("{path} is already {}.", encryption_label(encryption))
}

/// `encrypted`, `not encrypted`, or for values encryption the count and names of its values.
fn encryption_label(encryption: &Encryption) -> String {
    match encryption {
        Encryption::File => "encrypted".to_owned(),
        Encryption::None => "not encrypted".to_owned(),
        Encryption::Values(secrets) => {
            let names = secrets.identifiers();
            format!("{}: {}", values_encrypted(names.len()), named(&names))
        }
    }
}

/// The names of `names` that `others` does not have, in their order.
fn missing_from<'a>(names: Vec<&'a str>, others: &[&str]) -> Vec<&'a str> {
    names
        .into_iter()
        .filter(|name| !others.contains(name))
        .collect()
}

/// What `conflict` is: for a repository conflict, which side changed it. Then how the two versions
/// differ, with the home file in place of the version of an entry this machine removed.
pub(super) fn conflict_notes(conflict: &Conflict) -> Vec<Note> {
    let path = conflict.path();
    let info = match (conflict.kind, &conflict.mine, &conflict.theirs) {
        (ConflictKind::Home, ..) => format!("{path} on this Mac differs from the synced version."),
        (ConflictKind::Repository, None, _) => {
            format!("{path} changed on the remote but is no longer synced on this Mac.")
        }
        (ConflictKind::Repository, _, None) => {
            format!("{path} changed on this Mac but is no longer synced on the remote.")
        }
        (ConflictKind::Repository, ..) => {
            format!("{path} changed on this Mac and on the remote since the last sync.")
        }
    };
    let mine = conflict
        .mine
        .as_ref()
        .map(|v| v.bytes.as_slice())
        .or(conflict.home_file.as_deref());
    vec![
        Note::Info(info),
        Note::Diff(diff::lines(
            conflict.kind,
            mine,
            conflict.theirs.as_ref().map(|v| v.bytes.as_slice()),
        )),
    ]
}

/// The notes before the question whether to remove `files` from the remote.
pub(super) fn remove_notes(files: &[String]) -> Vec<Note> {
    let mut notes = vec![Note::Info(
        "The remote has no kumo data, only these files:".to_owned(),
    )];
    notes.extend(files.iter().cloned().map(Note::Detail));
    notes.push(Note::Info(
        "kumo removes them in a new commit. They stay in the git history.".to_owned(),
    ));
    notes
}

/// What was found at a typed path `shown` in `state`: a failure when it cannot be added.
pub(super) fn typed_path_note(shown: &HomePath, state: &FileState) -> Note {
    match state {
        FileState::Addable(_) => Note::Info(format!("Marked {shown} to add.")),
        FileState::Tracked { .. } => Note::Info(format!("{shown} is already tracked.")),
        FileState::Missing => Note::Failed(format!("{shown} does not exist.")),
        FileState::SameFileAs(other) => Note::Failed(format!(
            "{shown} is the same file as {other}, which is already tracked."
        )),
        FileState::Refused(refusal) => Note::Failed(refusal_sentence(shown, refusal)),
    }
}

/// The warnings for `path` added without encryption: a private key, names that look like secrets,
/// and those of commented-out values, at most three of each named.
fn secrets(path: &HomePath, warning: &SecretWarning) -> Vec<String> {
    let mut warnings = Vec::new();
    if warning.private_key {
        warnings.push(format!("{path} is not encrypted and holds a private key."));
    }
    if !warning.names.is_empty() {
        warnings.push(format!(
            "{path} is not encrypted and has names that look like secrets: {}.",
            named(&warning.names)
        ));
    }
    if !warning.commented.is_empty() {
        warnings.push(format!(
            "{path} is not encrypted and has commented-out values of names that look like \
             secrets: {}.",
            named(&warning.commented.names())
        ));
    }
    warnings
}

/// The warnings for `item` added with values encryption, as for [`values_left_warnings`].
fn values_left(item: &Item) -> Vec<String> {
    values_left_warnings(
        &item.row.path,
        item.private_key_unencrypted(),
        &item.unencrypted_secrets(),
        &item.commented_secrets(),
    )
}

/// The warnings for `path` with values encryption: for a private key when `private_key`, for the
/// secret-looking names `left` whose values stay not encrypted, and for `commented`. Each names at
/// most three.
fn values_left_warnings(
    path: &HomePath,
    private_key: bool,
    left: &[&str],
    commented: &Commented,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if private_key {
        warnings.push(format!(
            "{path} holds a private key, which values encryption leaves not encrypted."
        ));
    }
    if !left.is_empty() {
        warnings.push(format!(
            "{path}: the values of {} look secret but stay not encrypted.",
            named(left)
        ));
    }
    if !commented.is_empty() {
        warnings.push(format!(
            "{path} has commented-out values of {}, and values encryption leaves comments not \
             encrypted.",
            named(&commented.names())
        ));
    }
    warnings
}

/// [`first_three`] of `names`, printable.
fn named<S: AsRef<str>>(names: &[S]) -> String {
    printable(&first_three(names))
}

/// The paths `plan` sends, receives and forgets, in that order, without its resolved entries.
fn unresolved(plan: &SyncPlan) -> [Vec<&HomePath>; 3] {
    let unresolved = |path: &&HomePath| !plan.resolved.iter().any(|r| r.path == **path);
    [&plan.send, &plan.receive, &plan.forget].map(|paths| paths.iter().filter(unresolved).collect())
}

/// The confirmation's line for `resolved`, one of `plan`, padded like the other lines of the plan.
fn plan_resolution(plan: &SyncPlan, resolved: &Resolved) -> String {
    let Resolved {
        path, kind, choice, ..
    } = resolved;
    let side = choice_label(*kind, *choice);
    if resolved.removed {
        format!("{:<PLAN_LABEL_CELLS$}{path}, as on {side}", "forget")
    } else {
        let note = incoming_note(plan, path);
        format!("{:<PLAN_LABEL_CELLS$}{path} from {side}{note}", "keep")
    }
}

/// The report's line for `resolved`, one of `plan`.
fn report_resolution(plan: &SyncPlan, resolved: &Resolved) -> String {
    let Resolved {
        path, kind, choice, ..
    } = resolved;
    let side = choice_label(*kind, *choice);
    if resolved.removed {
        format!("Forgot {path}, as on {side}")
    } else {
        format!("Kept {path} from {side}{}", incoming_note(plan, path))
    }
}

/// What the write of `plan` to the home file at `path` does: `, new on this Mac` when there was no
/// file, then the permissions when they have an execute bit; else `, <before> → <after>` when the
/// permissions change, or `, <after>` when they keep an execute bit. Empty otherwise, and when
/// `plan` does not write `path`.
fn incoming_note(plan: &SyncPlan, path: &HomePath) -> String {
    let Some(Incoming { before, after }) = plan.incoming.get(path).copied() else {
        return String::new();
    };
    let executable = after.mode() & 0o111 != 0;
    match before {
        None if executable => format!(", new on this Mac, {after}"),
        None => ", new on this Mac".to_owned(),
        Some(before) if before != after => format!(", {before} → {after}"),
        Some(_) if executable => format!(", {after}"),
        Some(_) => String::new(),
    }
}

/// The line naming the folder `backups` describes and how many home files a sync copied there.
fn backed_up(backups: &BackupReport) -> String {
    format!(
        "Backed up {} to {BACKUPS_DIR}/{}",
        count(backups.count, "file"),
        printable(&backups.folder)
    )
}

fn hint(error: &Error) -> Option<&'static str> {
    match error {
        Error::Git { stderr, .. } if names_a_lock_file(stderr) => Some(LOCK_HINT),
        Error::Git {
            command: command @ ("clone" | "ls-remote" | "fetch" | "push"),
            stderr,
            ..
        } => Some(remote_hint(command, stderr)),
        Error::PushRefused { .. } => Some(PUSH_REFUSED_HINT),
        Error::DeveloperToolsMissing => {
            Some("Install them with xcode-select --install, then try again.")
        }
        Error::DetachedHead => {
            Some("Switch to your branch with git -C ~/.kumo/repo switch <branch>.")
        }
        Error::RemoteDetachedHead => Some(
            "Point the remote's HEAD at a branch with git symbolic-ref HEAD refs/heads/<branch>, \
             or use another remote.",
        ),
        Error::RemoteBranchMissing { .. } => Some(
            "Nothing was changed. If the branch was renamed on the remote, run git -C ~/.kumo/repo \
             branch -m <branch> with its new name, then try again. Otherwise check the remote URL.",
        ),
        Error::Locked { .. } => Some("Quit the other kumo first."),
        Error::CredentialsInUrl => Some(
            "Remove them from the URL; git uses your stored credentials, such as from gh auth \
             login and gh auth setup-git.",
        ),
        Error::PublicRemote => Some(
            "File paths, variable names, Mac names and commit emails in it are not encrypted. Make \
             it private, then try again.",
        ),
        Error::LocalNotADataRepo => Some("Move ~/.kumo somewhere else, then start kumo again."),
        Error::SealedKeyConflict { .. } => Some(
            "Quit kumo, move ~/.kumo away with mv ~/.kumo ~/.kumo-old, set up this Mac again, then \
             add the files above again.",
        ),
        Error::UnrelatedHistories => Some(
            "Nothing was changed. Check the remote URL. If the remote was set up again, quit kumo, \
             run mv ~/.kumo ~/.kumo-old, set up this Mac again, then add the files that the remote \
             does not track.",
        ),
        Error::UnsupportedFormat { .. } => Some(UNSUPPORTED_FORMAT_HINT),
        Error::RateLimited => Some("Try again in an hour."),
        Error::DownloadFailed { .. } => Some("Check your network, or try again later."),
        Error::Parse { file, .. } if in_data_repo(file) => Some(CORRUPT_HINT),
        Error::CorruptStore
        | Error::CorruptToken { .. }
        | Error::EncryptionMismatch
        | Error::InvalidEntry(_)
        | Error::InvalidEntryId(_)
        | Error::InvalidEntryFileName(_)
        | Error::InvalidKdfParams { .. }
        | Error::InvalidManifest(_) => Some(CORRUPT_HINT),
        Error::OperationInProgress(operation) => Some(abort_hint(operation)),
        Error::RemoteHasDataKey => Some("Choose Sync in the menu, then add the file again."),
        Error::RemoteKeyChanged => Some(REMOTE_KEY_HINT),
        Error::CannotEncode { .. } => Some(CANNOT_ENCODE_HINT),
        Error::EntryFileTooLarge { .. } => Some(ENTRY_FILE_HINT),
        Error::EncodedTooLarge { .. } => Some(ENCODED_HINT),
        Error::UnexpectedTopLevel { from, .. } => Some(source_hint(*from, REMOTE_TOP_LEVEL_HINT)),
        Error::InvalidAttributes { from } | Error::InvalidRepoLayout { from, .. } => {
            Some(source_hint(*from, REMOTE_LAYOUT_HINT))
        }
        Error::TooManyEntries { from, .. } | Error::StoreTooLarge { from, .. } => {
            Some(source_hint(*from, REMOTE_LIMIT_HINT))
        }
        _ => None,
    }
}

/// Whether `file`, the file of an [`Error::Parse`], is one of the data repository, not a setting of
/// this machine.
fn in_data_repo(file: &str) -> bool {
    KUMO_PATHS
        .iter()
        .any(|top| Path::new(file).starts_with(top))
}

/// Whether git's `stderr` names a lock file on this machine that already exists. Lines that start
/// with `remote:` are about files of the remote and do not count.
fn names_a_lock_file(stderr: &str) -> bool {
    stderr
        .lines()
        .any(|line| !line.starts_with("remote:") && line.contains(".lock': File exists"))
}

/// The hint, as in a sync, for a clone, ls-remote, fetch or push `command` that failed with
/// `stderr`. [`Report::from_first_run_error`] replaces the hints that fit only a sync.
fn remote_hint(command: &str, stderr: &str) -> &'static str {
    let has = |lines: &[&str]| lines.iter().any(|line| stderr.contains(line));
    if has(&SSH_REFUSALS) {
        SSH_HINT
    } else if command != "push"
        && (stderr.contains(FSCK_ERROR)
            || (stderr.contains(INDEX_PACK_FAILED) && !has(&TRANSFER_FAILURES)))
    {
        REMOTE_LAYOUT_HINT
    } else if has(&CREDENTIAL_PROMPTS) {
        CREDENTIALS_HINT
    } else if stderr.contains("Authentication failed") {
        AUTH_FAILED_HINT
    } else if has(&WRITE_REFUSALS) {
        NO_WRITE_HINT
    } else if stderr.contains("Repository not found")
        || (stderr.contains("repository '") && stderr.contains("' not found"))
    {
        NOT_FOUND_HINT
    } else if stderr.contains("'origin' does not appear to be a git repository") {
        NO_ORIGIN_HINT
    } else {
        NETWORK_HINT
    }
}

/// The hint for a git `operation` stopped halfway in the data repository.
fn abort_hint(operation: &str) -> &'static str {
    macro_rules! abort_with {
        ($operation:literal) => {
            concat!(
                "Finish or abort it in a terminal in ~/.kumo/repo first, for example with git ",
                $operation,
                " --abort."
            )
        };
    }
    match operation {
        "cherry-pick" => abort_with!("cherry-pick"),
        "revert" => abort_with!("revert"),
        "rebase" => abort_with!("rebase"),
        "am" => abort_with!("am"),
        _ => abort_with!("merge"),
    }
}

/// The hint for a commit from `from` that fails the checks of the data repository, with `remote`
/// for a commit from the remote.
fn source_hint(from: Source, remote: &'static str) -> &'static str {
    match from {
        Source::Remote => remote,
        Source::ThisMac => LOCAL_LAYOUT_HINT,
        Source::Change => LIMIT_HINT,
        Source::Merge => MERGE_HINT,
        Source::MergeBase => MERGE_BASE_HINT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::data::entry::Entry;
    use crate::data::manifest::Manifest;
    use crate::ops::files::{AddedFile, Group};
    use crate::tui::testing::{self, path, resolving_plan, values};

    fn git(command: &'static str, stderr: &str) -> Error {
        Error::Git {
            command,
            code: Some(128),
            stderr: stderr.to_owned(),
        }
    }

    #[test]
    fn ssh_refusals_get_the_ssh_hint() {
        for stderr in [
            "git@example.com: Permission denied (publickey).",
            "Host key verification failed.\nfatal: Could not read from remote repository.",
        ] {
            assert_eq!(
                Report::from_error(&git("fetch", stderr)).hint,
                Some(SSH_HINT)
            );
        }
        let missing = "fatal: '/r.git' does not appear to be a git repository\n\
                       fatal: Could not read from remote repository.";
        for stderr in ["fatal: unable to access", missing] {
            let other = Report::from_error(&git("push", stderr));
            assert_eq!(other.hint, Some(NETWORK_HINT), "{stderr}");
        }
        assert_eq!(
            Report::from_error(&git("merge", "Permission denied (publickey")).hint,
            None
        );
    }

    #[test]
    fn push_failures_get_hints_for_the_first_run_or_a_sync() {
        let refused = Error::PushRefused {
            reason: "pre-receive hook declined".to_owned(),
            stderr: String::new(),
        };
        let report = Report::from_error(&refused);
        assert_eq!(
            report.message,
            "the remote refused the push (pre-receive hook declined)"
        );
        assert_eq!(report.hint, Some(PUSH_REFUSED_HINT));
        assert_eq!(
            Report::from_first_run_error(&refused).hint,
            Some(FIRST_RUN_PUSH_REFUSED_HINT)
        );
        let rejected = Report::from_first_run_error(&Error::PushRejected);
        assert_eq!(
            rejected.message,
            "the remote changed while kumo was setting it up"
        );
        assert_eq!(rejected.hint, Some("kumo changed nothing. Try again."));
        let in_sync = Report::from_error(&Error::PushRejected);
        assert_eq!(in_sync.message, "the remote has new changes; sync again");
        assert_eq!(in_sync.hint, None);
        let network = Report::from_first_run_error(&git("push", "fatal: unable to access"));
        assert_eq!(network.hint, Some(FIRST_RUN_NETWORK_HINT));
    }

    #[test]
    fn remote_failures_get_a_hint_for_their_cause() {
        let cases = [
            (
                "fatal: could not read Username for 'https://github.com': terminal prompts \
                 disabled",
                CREDENTIALS_HINT,
            ),
            (
                "fatal: could not read Password for 'https://u@host': terminal prompts disabled",
                CREDENTIALS_HINT,
            ),
            (
                "remote: Invalid username or token.\nfatal: Authentication failed for \
                 'https://github.com/u/r.git/'",
                AUTH_FAILED_HINT,
            ),
            (
                "remote: Permission to u/r.git denied to v.\nfatal: unable to access \
                 'https://github.com/u/r.git/': The requested URL returned error: 403",
                NO_WRITE_HINT,
            ),
            (
                "ERROR: Permission to u/r.git denied to v.\nfatal: Could not read from remote \
                 repository.",
                NO_WRITE_HINT,
            ),
            (
                "remote: Repository not found.\nfatal: repository 'https://github.com/u/r.git/' \
                 not found",
                NOT_FOUND_HINT,
            ),
            (
                "ERROR: The key you are authenticating with has been marked as read only.\n\
                 fatal: Could not read from remote repository.",
                NO_WRITE_HINT,
            ),
            (
                "fatal: unable to access 'https://host/x.git/': The requested URL returned \
                 error: 403",
                NO_WRITE_HINT,
            ),
            (
                "fatal: repository 'https://host/x.git/' not found",
                NOT_FOUND_HINT,
            ),
            (
                "ERROR: Repository not found.\nfatal: Could not read from remote repository.",
                NOT_FOUND_HINT,
            ),
            (
                "fatal: 'origin' does not appear to be a git repository\nfatal: Could not read \
                 from remote repository.",
                NO_ORIGIN_HINT,
            ),
            (
                "fatal: unable to access 'https://host/': Could not resolve host",
                NETWORK_HINT,
            ),
        ];
        for (stderr, expected) in cases {
            for command in ["fetch", "push"] {
                let report = Report::from_error(&git(command, stderr));
                assert_eq!(report.hint, Some(expected), "{command}: {stderr}");
            }
        }
        for command in ["clone", "ls-remote"] {
            let first_run = |stderr| Report::from_first_run_error(&git(command, stderr)).hint;
            assert_eq!(
                first_run("remote: Repository not found."),
                Some(FIRST_RUN_NOT_FOUND_HINT)
            );
            assert_eq!(
                first_run("fatal: Could not resolve host"),
                Some(FIRST_RUN_NETWORK_HINT)
            );
            assert_eq!(
                first_run("fatal: could not read Username"),
                Some(CREDENTIALS_HINT)
            );
        }
        assert_eq!(
            Report::from_error(&git("push", "fsck error in packed object")).hint,
            Some(NETWORK_HINT)
        );
    }

    #[test]
    fn a_lock_file_on_this_mac_gets_how_to_clear_it() {
        let index = "fatal: Unable to create '/h/.kumo/repo/.git/index.lock': File exists.\n\n\
                     Another git process seems to be running in this repository";
        let head = "error: update_ref failed for ref 'HEAD': cannot lock ref 'HEAD': Unable to \
                    create '/h/.kumo/repo/.git/HEAD.lock': File exists.";
        let tracking = "remote: Enumerating objects: 3, done.\nerror: cannot lock ref \
                        'refs/remotes/origin/main': Unable to create \
                        '/h/.kumo/repo/.git/refs/remotes/origin/main.lock': File exists.";
        let on_the_remote = "remote: error: cannot lock ref 'refs/heads/main': Unable to create \
                             '/srv/r.git/refs/heads/main.lock': File exists.";
        let name_taken = "error: cannot lock ref 'refs/remotes/origin/main/x': \
                          'refs/remotes/origin/main' exists; cannot create \
                          'refs/remotes/origin/main/x'";
        let refused = "fatal: Unable to create '/h/.kumo/repo/.git/index.lock': Permission denied";
        let not_a_lock = "fatal: cannot create directory at 'store': File exists";
        for (command, stderr, expected) in [
            ("merge --abort", index, Some(LOCK_HINT)),
            ("reset", head, Some(LOCK_HINT)),
            ("fetch", tracking, Some(LOCK_HINT)),
            ("push", on_the_remote, Some(NETWORK_HINT)),
            ("fetch", name_taken, Some(NETWORK_HINT)),
            ("reset", refused, None),
            ("reset", not_a_lock, None),
        ] {
            let report = Report::from_error(&git(command, stderr));
            assert_eq!(report.hint, expected, "{command}: {stderr}");
        }
    }

    #[test]
    fn data_that_does_not_read_back_gets_how_to_undo_its_commit() {
        let hint = |error| Report::from_error(&error).hint;
        for error in [
            Error::CorruptStore,
            Error::CorruptToken {
                identifier: "TOKEN".to_owned(),
                line: 1,
            },
            Error::EncryptionMismatch,
            Error::InvalidEntry("bad"),
            Error::InvalidEntryId("x".to_owned()),
            Error::InvalidEntryFileName("x".to_owned()),
            Error::InvalidKdfParams {
                log_n: 21,
                r: 8,
                p: 1,
            },
            Error::InvalidManifest("bad"),
        ] {
            assert_eq!(hint(error), Some(CORRUPT_HINT));
        }
        assert_eq!(
            hint(Error::UnsupportedFormat { found: 9 }),
            Some(UNSUPPORTED_FORMAT_HINT)
        );
        assert!(
            hint(Error::LocalNotADataRepo)
                .unwrap()
                .contains("Move ~/.kumo")
        );
        for remote in [
            REMOTE_TOP_LEVEL_HINT,
            REMOTE_LAYOUT_HINT,
            REMOTE_LIMIT_HINT,
            REMOTE_KEY_HINT,
        ] {
            assert!(
                remote.ends_with("clone the remote elsewhere, git revert the commit and push.")
            );
        }
    }

    #[test]
    fn only_files_of_the_data_repository_that_do_not_parse_get_how_to_undo_their_commit() {
        let id = "0123456789ab".parse().unwrap();
        let entry = |text: &str| Entry::from_toml(id, text.as_bytes()).unwrap_err();
        let manifest = |text: &str| Manifest::from_toml(text.as_bytes()).unwrap_err();
        for error in [
            entry("not toml"),
            entry("path = \"~/.a\"\npermissions = \"0600\"\nencryption = \"whole\"\n"),
            manifest("not toml"),
            manifest("format = 1\nextra = 1\n"),
        ] {
            assert!(matches!(error, Error::Parse { .. }), "{error:?}");
            assert_eq!(
                Report::from_error(&error).hint,
                Some(CORRUPT_HINT),
                "{error}"
            );
        }
        let settings = Config::from_toml(b"machine = \"a\"\nextra = 1\n").unwrap_err();
        assert!(matches!(settings, Error::Parse { .. }), "{settings:?}");
        assert_eq!(Report::from_error(&settings).hint, None);
    }

    #[test]
    fn opening_a_kumo_toml_that_does_not_read_back_gets_how_to_restore_it() {
        let hint = |error: &Error| Report::from_open_error(error).hint;
        for error in [
            Manifest::from_toml(b"not toml").unwrap_err(),
            Manifest::from_toml(b"").unwrap_err(),
            Error::InvalidKdfParams {
                log_n: 21,
                r: 8,
                p: 1,
            },
        ] {
            assert_eq!(hint(&error), Some(OPEN_CORRUPT_HINT), "{error}");
        }
        let settings = Config::from_toml(b"not toml").unwrap_err();
        assert_eq!(hint(&settings), None);
        for error in [
            Error::LocalNotADataRepo,
            Error::OperationInProgress("merge"),
        ] {
            assert_eq!(Report::from_open_error(&error), Report::from_error(&error));
        }
    }

    #[test]
    fn a_sealed_key_conflict_names_the_files_to_add_again_and_how() {
        let report = Report::from_error(&Error::SealedKeyConflict {
            add_again: vec!["~/.a".to_owned(), "~/.b".to_owned()],
        });
        assert_eq!(report.details, ["Add again: ~/.a", "Add again: ~/.b"]);
        assert!(report.hint.unwrap().contains("mv ~/.kumo ~/.kumo-old"));
    }

    #[test]
    fn unrelated_histories_get_the_hint_to_check_the_url_or_set_up_again() {
        let hint = Report::from_error(&Error::UnrelatedHistories).hint.unwrap();
        assert!(hint.contains("Check the remote URL."), "{hint}");
        assert!(hint.contains("mv ~/.kumo ~/.kumo-old"), "{hint}");
    }

    #[test]
    fn an_operation_in_progress_gets_the_abort_command_of_that_operation() {
        for operation in ["merge", "cherry-pick", "revert", "rebase", "am"] {
            let hint = Report::from_error(&Error::OperationInProgress(operation))
                .hint
                .unwrap();
            assert!(
                hint.ends_with(&format!("git {operation} --abort.")),
                "{hint}"
            );
        }
    }

    #[test]
    fn missing_tools_missing_branches_and_detached_heads_get_the_command_that_fixes_them() {
        let hint = |error| Report::from_error(&error).hint.unwrap();
        let missing = Error::RemoteBranchMissing {
            branch: "main".to_owned(),
            others: vec!["trunk".to_owned()],
        };
        assert!(hint(missing).contains("git -C ~/.kumo/repo branch -m <branch>"));
        assert!(hint(Error::DeveloperToolsMissing).contains("xcode-select --install"));
        assert!(hint(Error::DetachedHead).contains("git -C ~/.kumo/repo switch <branch>"));
        assert!(
            hint(Error::RemoteDetachedHead).contains("git symbolic-ref HEAD refs/heads/<branch>")
        );
    }

    #[test]
    fn a_refused_commit_gets_the_hint_of_where_it_came_from() {
        let top_level = |from| Error::UnexpectedTopLevel {
            name: "README".to_owned(),
            from,
        };
        let layout = |from| Error::InvalidRepoLayout {
            reason: "an entry file is larger than 64 KiB",
            from,
        };
        let entries = |from| Error::TooManyEntries { limit: 1, from };
        let stores = |from| Error::StoreTooLarge { limit: 1, from };
        let attributes = |from| Error::InvalidAttributes { from };
        let cases = [
            (top_level(Source::Remote), REMOTE_TOP_LEVEL_HINT),
            (attributes(Source::Remote), REMOTE_LAYOUT_HINT),
            (layout(Source::Remote), REMOTE_LAYOUT_HINT),
            (entries(Source::Remote), REMOTE_LIMIT_HINT),
            (stores(Source::Remote), REMOTE_LIMIT_HINT),
            (top_level(Source::ThisMac), LOCAL_LAYOUT_HINT),
            (attributes(Source::ThisMac), LOCAL_LAYOUT_HINT),
            (layout(Source::ThisMac), LOCAL_LAYOUT_HINT),
            (entries(Source::ThisMac), LOCAL_LAYOUT_HINT),
            (stores(Source::ThisMac), LOCAL_LAYOUT_HINT),
            (entries(Source::Change), LIMIT_HINT),
            (stores(Source::Change), LIMIT_HINT),
            (layout(Source::Merge), MERGE_HINT),
            (stores(Source::Merge), MERGE_HINT),
            (layout(Source::MergeBase), MERGE_BASE_HINT),
            (top_level(Source::MergeBase), MERGE_BASE_HINT),
            (Error::EntryFileTooLarge { limit: 1 }, ENTRY_FILE_HINT),
            (Error::RemoteKeyChanged, REMOTE_KEY_HINT),
            (
                Error::EncodedTooLarge {
                    path: "~/.env".to_owned(),
                    limit: 1,
                },
                ENCODED_HINT,
            ),
        ];
        for (error, hint) in cases {
            assert_eq!(Report::from_error(&error).hint, Some(hint), "{error:?}");
        }
        assert_eq!(
            Report::from_first_run_error(&attributes(Source::Remote)).hint,
            Some(REMOTE_LAYOUT_HINT)
        );
        let fsck = "error: object 4f8f: duplicateEntries: contains duplicate file entries\n\
                    fatal: fsck error in packed object";
        let mode = "error: object 6003 is a tree, not a blob\nfatal: index-pack failed";
        for stderr in [fsck, mode] {
            for command in ["fetch", "clone"] {
                assert_eq!(
                    Report::from_error(&git(command, stderr)).hint,
                    Some(REMOTE_LAYOUT_HINT)
                );
            }
        }
        let stopped = [
            "fatal: early EOF\nfatal: index-pack failed",
            "error: RPC failed; curl 18 transfer closed\nfatal: index-pack failed",
            "fetch-pack: unexpected disconnect while reading sideband packet\n\
             fatal: index-pack failed",
            "fatal: write error: No space left on device\nfatal: index-pack failed",
            "fatal: unable to access 'https://host/x.git/': Recv failure: Operation timed out",
            "error: RPC failed; curl 56 Recv failure: Operation timed out\nfatal: early EOF\n\
             fatal: index-pack failed",
            "Connection timed out during banner exchange\nConnection to host port 22 timed out\n\
             fatal: Could not read from remote repository.",
            "Timeout, server host not responding.\nfatal: early EOF\nfatal: index-pack failed",
        ];
        for stderr in stopped {
            assert_eq!(
                Report::from_error(&git("fetch", stderr)).hint,
                Some(NETWORK_HINT),
                "{stderr}"
            );
            assert_eq!(
                Report::from_first_run_error(&git("clone", stderr)).hint,
                Some(FIRST_RUN_NETWORK_HINT),
                "{stderr}"
            );
        }
    }

    #[test]
    fn sources_become_printable_details() {
        let error = Error::Io {
            action: "read",
            path: "/a".into(),
            source: std::io::Error::other("bad\u{1b}[31m"),
        };
        let report = Report::from_error(&error);
        assert_eq!(report.message, "cannot read '/a'");
        assert_eq!(report.details, ["bad?[31m"]);
        assert!(report.failed);
    }

    #[test]
    fn a_file_that_cannot_be_encoded_names_its_line_and_gets_a_hint() {
        let error = Error::CannotEncode {
            path: "~/.env".to_owned(),
            source: Box::new(Error::UnparseableLine { line: 3 }),
        };
        let report = Report::from_error(&error);
        assert_eq!(report.message, "cannot encrypt the values of '~/.env'");
        assert_eq!(
            report.details,
            ["line 3 is not a NAME=value assignment, comment or blank line"]
        );
        assert_eq!(report.hint, Some(CANNOT_ENCODE_HINT));
    }

    #[test]
    fn a_sync_lists_what_it_did() {
        let plan = crate::sync::SyncPlan {
            send: vec!["~/.a".parse().unwrap()],
            receive: vec!["~/.b".parse().unwrap()],
            ..Default::default()
        };
        let report = Report::from_sync(&synced(plan));
        assert_eq!(report.details, ["Sent ~/.a", "Received ~/.b"]);
        assert!(!report.failed);
    }

    /// A sync that went ahead with `plan` and replaced no home file.
    fn synced(plan: SyncPlan) -> SyncOutcome {
        SyncOutcome::Synced {
            plan: Box::new(plan),
            backups: None,
        }
    }

    fn backups(count: usize) -> BackupReport {
        BackupReport {
            folder: "20231114T221320Z-2".to_owned(),
            count,
        }
    }

    #[test]
    fn received_files_note_new_files_and_permissions() {
        let mode = |m: &str| -> crate::fs::Permissions { m.parse().unwrap() };
        let cases = [
            (None, "0644", ", new on this Mac"),
            (None, "0755", ", new on this Mac, 0755"),
            (Some("0644"), "0755", ", 0644 → 0755"),
            (Some("0755"), "0644", ", 0755 → 0644"),
            (Some("0755"), "0755", ", 0755"),
            (Some("0644"), "0644", ""),
        ];
        for (before, after, note) in cases {
            let plan = SyncPlan {
                receive: vec![path("~/.b")],
                forget: vec![path("~/.b")],
                incoming: [(
                    path("~/.b"),
                    Incoming {
                        before: before.map(mode),
                        after: mode(after),
                    },
                )]
                .into(),
                ..Default::default()
            };
            assert_eq!(
                plan_notes(&plan)[1..3],
                [
                    Note::Detail(format!("receive ~/.b{note}")),
                    Note::Detail("forget  ~/.b".to_owned()),
                ],
                "{before:?} {after}"
            );
            assert_eq!(
                Report::from_sync(&synced(plan)).details,
                [format!("Received ~/.b{note}"), "Forgot ~/.b".to_owned()]
            );
        }
    }

    #[test]
    fn a_kept_version_that_is_written_notes_its_permissions() {
        let mut plan = resolving_plan();
        plan.incoming = [(
            path("~/.b"),
            Incoming {
                before: Some("0600".parse().unwrap()),
                after: "0640".parse().unwrap(),
            },
        )]
        .into();
        assert!(
            plan_notes(&plan).contains(&Note::Detail(
                "keep    ~/.b from the synced version, 0600 → 0640".to_owned()
            )),
            "{:?}",
            plan_notes(&plan)
        );
        assert!(
            Report::from_sync(&synced(plan))
                .details
                .contains(&"Kept ~/.b from the synced version, 0600 → 0640".to_owned())
        );
    }

    #[test]
    fn a_sync_names_its_backups_after_what_it_did() {
        let plan = SyncPlan {
            receive: vec![path("~/.b")],
            ..Default::default()
        };
        for (count, files) in [(1, "1 file"), (2, "2 files")] {
            let outcome = SyncOutcome::Synced {
                plan: Box::new(plan.clone()),
                backups: Some(backups(count)),
            };
            assert_eq!(
                Report::from_sync(&outcome).details,
                [
                    "Received ~/.b".to_owned(),
                    format!("Backed up {files} to ~/.kumo/backups/20231114T221320Z-2"),
                ]
            );
        }
    }

    #[test]
    fn a_failed_sync_names_the_backups_it_made_and_keeps_its_hint() {
        let failure = SyncFailure {
            error: Error::PushRejected,
            backups: Some(backups(1)),
        };
        let report = Report::from_sync_failure(&failure);
        assert!(report.failed);
        assert_eq!(report.message, "the remote has new changes; sync again");
        assert_eq!(
            report.details,
            ["Backed up 1 file to ~/.kumo/backups/20231114T221320Z-2"]
        );
        assert_eq!(report.hint, Report::from_error(&Error::PushRejected).hint);
        let without = Box::<SyncFailure>::from(Error::PushRejected);
        assert_eq!(
            Report::from_sync_failure(&without),
            Report::from_error(&Error::PushRejected)
        );
    }

    #[test]
    fn a_sync_repeats_its_warnings_after_what_it_did() {
        let plan = crate::sync::SyncPlan {
            send: vec![path("~/.a")],
            weakened: vec![crate::sync::Weakened {
                path: path("~/.a"),
                before: Encryption::File,
                after: Encryption::None,
            }],
            exposed: vec![crate::sync::Exposed {
                path: path("~/.a"),
                warning: crate::sync::safety::scan(b"API_KEY=1\n"),
            }],
            ..Default::default()
        };
        let notes = Report::from_sync(&synced(plan)).into_notes();
        assert_eq!(
            notes,
            [
                Note::Done("Synced.".to_owned()),
                Note::Detail("Sent ~/.a".to_owned()),
                Note::Warning("Encryption weakened: ~/.a, encrypted → not encrypted.".to_owned()),
                Note::Warning(
                    "The values of API_KEY in ~/.a look secret and are not encrypted. Anyone who \
                     can read the remote can read them now."
                        .to_owned()
                ),
            ]
        );
    }

    #[test]
    fn values_encryption_that_drops_values_names_them() {
        let plan = crate::sync::SyncPlan {
            weakened: vec![crate::sync::Weakened {
                path: path("~/.env"),
                before: values(&["A", "B", "C", "D"]),
                after: values(&["A", "B", "C", "E"]),
            }],
            ..Default::default()
        };
        assert_eq!(
            plan_warnings(&plan, "after Sync"),
            ["Encryption weakened: the values of D in ~/.env are no longer encrypted."]
        );
    }

    #[test]
    fn a_sync_lists_the_versions_it_kept() {
        let report = Report::from_sync(&synced(resolving_plan()));
        assert_eq!(
            report.details,
            [
                "Received ~/.c",
                "Forgot ~/.e",
                "Kept ~/.a from this Mac",
                "Kept ~/.b from the synced version",
                "Forgot ~/.d, as on the remote",
            ]
        );
        let merge = Report::from_sync(&SyncOutcome::NonEntryConflict);
        assert_eq!(merge.hint, Some(MERGE_HINT));
    }

    #[test]
    fn entries_tracked_again_are_counted_and_named_last() {
        let plan = SyncPlan {
            receive: vec![path("~/.a")],
            merged: vec![Merged {
                path: path("~/.f"),
                kind: ConflictKind::Repository,
            }],
            tracked_again: vec![path("~/.testrc")],
            divergence: Some(crate::git::Divergence {
                ahead: 0,
                behind: 2,
            }),
            ..Default::default()
        };
        assert_eq!(
            plan_notes(&plan),
            [
                Note::Info("0 send · 1 receive · 0 forget · 1 merge · 1 track again".to_owned()),
                Note::Detail("receive ~/.a".to_owned()),
                Note::Detail(
                    "merge   ~/.f: edits from this Mac and the remote combined".to_owned()
                ),
                Note::Detail("track   ~/.testrc again; this Mac's file already matches".to_owned()),
                Note::Info("0 commits to push · 2 commits to pull".to_owned()),
            ]
        );
        assert_eq!(
            Report::from_sync(&synced(plan)).details,
            ["Received ~/.a", "Merged ~/.f", "Tracked ~/.testrc again"]
        );

        let only = SyncPlan {
            tracked_again: vec![path("~/.testrc")],
            ..Default::default()
        };
        assert_eq!(
            plan_notes(&only)[0],
            Note::Info("0 send · 0 receive · 0 forget · 1 track again".to_owned())
        );
    }

    #[test]
    fn merged_entries_are_counted_and_named_after_the_kept_ones() {
        let merged = |rel, kind| Merged {
            path: path(rel),
            kind,
        };
        let only_merges = SyncPlan {
            merged: vec![
                merged("~/.f", ConflictKind::Repository),
                merged("~/.g", ConflictKind::Home),
            ],
            incoming: [(
                path("~/.g"),
                Incoming {
                    before: Some("0600".parse().unwrap()),
                    after: "0640".parse().unwrap(),
                },
            )]
            .into(),
            ..Default::default()
        };
        assert_eq!(
            plan_notes(&only_merges),
            [
                Note::Info("0 send · 0 receive · 0 forget · 2 merge".to_owned()),
                Note::Detail(
                    "merge   ~/.f: edits from this Mac and the remote combined".to_owned()
                ),
                Note::Detail(
                    "merge   ~/.g: edits from this Mac and the synced version combined, 0600 → 0640"
                        .to_owned()
                ),
                Note::Warning(EMPTY_REMOTE.to_owned()),
            ]
        );
        assert_eq!(
            Report::from_sync(&synced(only_merges)).details,
            ["Merged ~/.f", "Merged ~/.g, 0600 → 0640"]
        );

        let mut plan = resolving_plan();
        plan.merged = vec![merged("~/.f", ConflictKind::Repository)];
        let notes = plan_notes(&plan);
        assert_eq!(
            notes[0],
            Note::Info("0 send · 1 receive · 2 forget · 2 keep · 1 merge".to_owned())
        );
        assert_eq!(
            notes[notes.len() - 4..],
            [
                Note::Detail("forget  ~/.d, as on the remote".to_owned()),
                Note::Detail(
                    "merge   ~/.f: edits from this Mac and the remote combined".to_owned()
                ),
                Note::Warning(EMPTY_REMOTE.to_owned()),
                Note::Hint("Forgotten entries are no longer synced; their files stay."),
            ]
        );
        let report = Report::from_sync(&synced(plan));
        assert_eq!(
            report.details.last().map(String::as_str),
            Some("Merged ~/.f")
        );
    }

    #[test]
    fn applied_files_are_named_or_counted_with_what_sync_does_next() {
        let id = "000000000002".parse().unwrap();
        let applied = |added: &[&str], untracked: &[&str]| {
            Report::applied(&Applied {
                untracked: untracked.iter().map(|p| path(p)).collect(),
                added: added
                    .iter()
                    .map(|p| AddedFile { id, path: path(p) })
                    .collect(),
            })
        };
        let one = applied(&["~/.a"], &[]);
        assert_eq!(one.message, "Added ~/.a.");
        assert_eq!(one.details, Vec::<String>::new());
        assert_eq!(
            one.hint,
            Some("It is committed on this Mac. Sync sends it to the remote.")
        );
        let two = applied(&["~/.a", "~/.b"], &[]);
        assert_eq!(two.message, "Added 2 files.");
        assert_eq!(two.details, ["Added ~/.a", "Added ~/.b"]);
        assert_eq!(
            two.hint,
            Some("They are committed on this Mac. Sync sends them to the remote.")
        );
        let stopped = applied(&[], &["~/.z"]);
        assert_eq!(stopped.message, "Stopped tracking ~/.z.");
        assert_eq!(
            stopped.hint,
            Some(
                "It stays in your home directory. After Sync, your other Macs stop syncing it \
                 and keep their copies."
            )
        );
        let stopped = applied(&[], &["~/.y", "~/.z"]);
        assert_eq!(stopped.message, "Stopped tracking 2 files.");
        assert_eq!(
            stopped.details,
            ["Stopped tracking ~/.y", "Stopped tracking ~/.z"]
        );
        assert_eq!(
            stopped.hint,
            Some(
                "They stay in your home directory. After Sync, your other Macs stop syncing \
                 them and keep their copies."
            )
        );
        let both = applied(&["~/.a"], &["~/.z"]);
        assert_eq!(both.message, "Added ~/.a and stopped tracking ~/.z.");
        assert_eq!(both.details, ["Added ~/.a", "Stopped tracking ~/.z"]);
        assert_eq!(
            both.hint,
            Some(
                "The changes are committed on this Mac. Sync sends them to the remote; the files \
                 you stopped tracking stay in your home directory."
            )
        );
    }

    #[test]
    fn a_changed_encryption_names_the_values_it_now_encrypts() {
        let converted = Converted {
            id: "000000000003".parse().unwrap(),
            path: path("~/.env"),
            from: Encryption::File,
            to: values(&["A", "B", "C", "D"]),
        };
        let report = Report::converted(&converted);
        assert_eq!(report.message, "Changed the encryption of ~/.env.");
        assert_eq!(
            report.details,
            ["Now 4 values encrypted: A, B, C and 1 more"]
        );
        assert_eq!(report.hint, Some(COMMITTED_HINT));
        assert!(!report.failed);
    }

    #[test]
    fn secrets_name_a_private_key_and_at_most_three_names() {
        let warning = SecretWarning {
            names: ["A", "B", "C", "D", "E"].map(str::to_owned).to_vec(),
            private_key: true,
            ..crate::sync::safety::scan(b"#A_KEY=1\n#B_KEY=1\n#C_KEY=1\n#D_KEY=1\n")
        };
        assert_eq!(
            secrets(&path("~/.k"), &warning),
            [
                "~/.k is not encrypted and holds a private key.",
                "~/.k is not encrypted and has names that look like secrets: A, B, C and 2 more.",
                "~/.k is not encrypted and has commented-out values of names that look like \
                 secrets: A_KEY, B_KEY, C_KEY and 1 more.",
            ]
        );
        assert_eq!(
            secrets(&path("~/.k"), &SecretWarning::default()),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_change_to_values_warns_about_commented_out_values_of_names_not_warned_about() {
        let mut inspection = testing::env_inspection(values(&["A", "PORT"]));
        inspection.scan =
            Scan::of(b"A=1\nPORT=1\nDB_KEY=1\n#A=0\n#PORT=0\n#DB_KEY=0\n#OLD_KEY=0\n#HOST=0\n");
        let warnings: Vec<_> = convert_notes(&inspection, &values(&["A"]))
            .into_iter()
            .filter_map(|note| match note {
                Note::Warning(text) => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(
            warnings,
            [
                "The values of PORT in ~/.env will not be encrypted. Anyone who can read the \
                 remote can read them after Sync.",
                "~/.env: the values of DB_KEY look secret but stay not encrypted.",
                "~/.env has commented-out values of A, OLD_KEY, and values encryption leaves \
                 comments not encrypted.",
            ]
        );
    }

    #[test]
    fn adding_with_values_warns_about_commented_out_values_of_names_not_warned_about() {
        let scan = Scan::of(b"PORT=1\nDB_KEY=1\n#PORT=0\n#DB_KEY=0\n#OLD_KEY=0\n#HOST=0\n");
        let item = Item {
            row: testing::file_row(".env", Group::Other, FileState::Addable(scan)),
            marked: true,
            encryption: values(&["PORT"]),
        };
        assert_eq!(
            values_left(&item),
            [
                "~/.env: the values of DB_KEY look secret but stay not encrypted.",
                "~/.env has commented-out values of OLD_KEY, PORT, and values encryption leaves \
                 comments not encrypted.",
            ]
        );
    }

    #[test]
    fn a_change_to_no_encryption_warns_about_secrets_or_else_that_it_is_not_encrypted() {
        let warnings = |names: &[&str]| {
            let mut inspection = testing::env_inspection(Encryption::File);
            inspection.scan.warning = SecretWarning {
                names: names.iter().map(|&name| name.to_owned()).collect(),
                ..SecretWarning::default()
            };
            convert_notes(&inspection, &Encryption::None)
                .into_iter()
                .filter_map(|note| match note {
                    Note::Warning(text) => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            warnings(&[]),
            [
                "~/.env will not be encrypted. Anyone who can read the remote can read it after \
                 Sync."
            ]
        );
        assert_eq!(
            warnings(&["API_TOKEN"]),
            ["~/.env is not encrypted and has names that look like secrets: API_TOKEN."]
        );
    }
}

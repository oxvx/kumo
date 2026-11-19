//! What the notes tell the user about an error, the result of a job, a plan, the marked files and
//! a conflict.

use std::error::Error as _;

use super::files::Item;
use super::{Note, diff};
use crate::Error;
use crate::fs::home::HomePath;
use crate::ops::files::{Applied, FileState};
use crate::sync::safety::SecretWarning;
use crate::sync::{Conflict, ConflictKind, Resolved, SyncOutcome, SyncPlan};
use crate::tui::wording::{choice_label, count, refusal_sentence};

/// The cells the kind of each line of a plan takes, so the paths after it line up.
const PLAN_LABEL_CELLS: usize = 8;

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

const NETWORK_HINT: &str = "Check the remote URL and your network, then try again.";

const MERGE_HINT: &str = "kumo merges only the files it tracks. Merge the remote with git in a \
                          terminal in ~/.kumo, then sync again.";

const CANNOT_ENCODE_HINT: &str = "Fix the file, or choose another encryption for it in Files.";

/// What a cancelled sync or apply of the files tells the user.
pub(crate) const CANCELLED: &str = "Cancelled. Nothing was changed.";

/// A message with optional detail lines and a hint on what to do next.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Report {
    pub(crate) message: String,
    pub(crate) details: Vec<String>,
    pub(crate) hint: Option<&'static str>,
    /// Whether the job failed, as opposed to ending as asked.
    pub(crate) failed: bool,
}

impl Report {
    fn done(message: &str) -> Self {
        Self {
            message: message.to_owned(),
            details: Vec::new(),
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
        Self {
            message: error.to_string(),
            details,
            hint: hint(error),
            failed: true,
        }
    }

    pub(crate) fn from_sync(outcome: &SyncOutcome) -> Self {
        match outcome {
            SyncOutcome::UpToDate => Self::done("Already up to date."),
            SyncOutcome::Cancelled => Self::done(CANCELLED),
            SyncOutcome::Synced(plan) => {
                let mut report = Self::done("Synced.");
                let labels = ["Sent", "Received", "Forgot"];
                for (label, paths) in labels.into_iter().zip(unresolved(plan)) {
                    report
                        .details
                        .extend(paths.iter().map(|path| format!("{label} {path}")));
                }
                report.details.extend(plan.resolved.iter().map(kept));
                report
            }
            SyncOutcome::NonEntryConflict => Self {
                message: "git could not merge the remote. The merge was undone and nothing was \
                          pushed."
                    .to_owned(),
                details: Vec::new(),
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
            (1, 0) => "It is committed on this Mac. Sync sends it to the remote.",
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

    /// The message, then the details and the hint.
    pub(super) fn into_notes(self) -> Vec<Note> {
        let mut notes = vec![if self.failed {
            Note::Failed(self.message)
        } else {
            Note::Done(self.message)
        }];
        notes.extend(self.details.into_iter().map(Note::Detail));
        notes.extend(self.hint.map(Note::Hint));
        notes
    }
}

/// The counts and paths of `plan` when it moves or resolves any file, the resolved entries last,
/// then its commits when the two sides differ, or that the remote has none.
pub(super) fn plan_notes(plan: &SyncPlan) -> Vec<Note> {
    let mut notes = Vec::new();
    let [send, receive, forget] = unresolved(plan);
    let forgotten = plan.resolved.iter().filter(|r| r.removed).count();
    let kept = plan.resolved.len() - forgotten;
    let any_forget = !forget.is_empty() || forgotten > 0;
    let moves = !(send.is_empty() && receive.is_empty() && forget.is_empty());
    if moves || !plan.resolved.is_empty() {
        let mut counts = vec![
            format!("{} send", send.len()),
            format!("{} receive", receive.len()),
            format!("{} forget", forget.len() + forgotten),
        ];
        if kept > 0 {
            counts.push(format!("{kept} keep"));
        }
        notes.push(Note::Info(counts.join(" · ")));
        for (kind, paths) in [("send", send), ("receive", receive), ("forget", forget)] {
            for path in paths {
                notes.push(Note::Detail(format!("{kind:<PLAN_LABEL_CELLS$}{path}")));
            }
        }
        for resolved in &plan.resolved {
            notes.push(Note::Detail(planned(resolved)));
        }
    }
    match plan.divergence {
        Some(divergence) if divergence.ahead == 0 && divergence.behind == 0 => {}
        Some(divergence) => notes.push(Note::Info(format!(
            "{} to push · {} to pull",
            count(divergence.ahead, "commit"),
            count(divergence.behind, "commit")
        ))),
        None => notes.push(Note::Info("The remote has no commits yet.".to_owned())),
    }
    if any_forget {
        notes.push(Note::Hint(
            "Forgotten entries are no longer synced; their files stay.",
        ));
    }
    notes
}

/// The counts of the marked `items`, a line for each, a warning for each file added without
/// encryption that looks like it holds secrets, and hints.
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
            let unencrypted = if item.unencrypted {
                ", not encrypted"
            } else {
                ""
            };
            notes.push(Note::Detail(format!(
                "{:<CHANGE_LABEL_CELLS$}{path}{unencrypted}",
                "add"
            )));
        }
    }
    let mut warned = false;
    for item in items
        .iter()
        .filter(|item| item.adding() && item.unencrypted)
    {
        if let FileState::Addable(scan) = &item.row.state {
            for text in secrets(&item.row.path, &scan.warning) {
                notes.push(Note::Warning(text));
                warned = true;
            }
        }
    }
    if untracking > 0 {
        notes.push(Note::Hint(
            "Files you stop tracking stay in your home directory.",
        ));
    }
    if warned {
        notes.push(Note::Hint("To encrypt a file, answer n and press e on it."));
    }
    notes
}

/// What `conflict` is: for a repository conflict, which side changed it. Then how the two versions
/// differ.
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
    vec![
        Note::Info(info),
        Note::Diff(diff::lines(
            conflict.kind,
            conflict.mine.as_ref().map(|v| v.bytes.as_slice()),
            conflict.theirs.as_ref().map(|v| v.bytes.as_slice()),
        )),
    ]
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

/// The warnings for `path` added without encryption: a private key, and names that look like
/// secrets, at most three of them named.
fn secrets(path: &HomePath, warning: &SecretWarning) -> Vec<String> {
    const NAMED: usize = 3;
    let mut warnings = Vec::new();
    if warning.private_key {
        warnings.push(format!("{path} is not encrypted and holds a private key."));
    }
    if !warning.names.is_empty() {
        let shown = warning.names[..warning.names.len().min(NAMED)].join(", ");
        let names = match warning.names.len().saturating_sub(NAMED) {
            0 => shown,
            more => format!("{shown} and {more} more"),
        };
        warnings.push(format!(
            "{path} is not encrypted and has names that look like secrets: {}.",
            printable(&names)
        ));
    }
    warnings
}

/// The paths `plan` sends, receives and forgets, in that order, without its resolved entries.
fn unresolved(plan: &SyncPlan) -> [Vec<&HomePath>; 3] {
    let unresolved = |path: &&HomePath| !plan.resolved.iter().any(|r| r.path == **path);
    [&plan.send, &plan.receive, &plan.forget].map(|paths| paths.iter().filter(unresolved).collect())
}

/// The confirmation's line for `resolved`, padded like the other lines of the plan.
fn planned(resolved: &Resolved) -> String {
    let Resolved {
        path, kind, choice, ..
    } = resolved;
    let side = choice_label(*kind, *choice);
    match resolved {
        Resolved { removed: true, .. } => {
            format!("{:<PLAN_LABEL_CELLS$}{path}, as on {side}", "forget")
        }
        Resolved {
            backup: Some(backup),
            ..
        } => format!(
            "{:<PLAN_LABEL_CELLS$}{path} from {side}; this Mac's file is copied to {backup}",
            "keep"
        ),
        _ => format!("{:<PLAN_LABEL_CELLS$}{path} from {side}", "keep"),
    }
}

/// The report's line for `resolved`.
fn kept(resolved: &Resolved) -> String {
    let Resolved {
        path, kind, choice, ..
    } = resolved;
    let side = choice_label(*kind, *choice);
    match resolved {
        Resolved { removed: true, .. } => format!("Forgot {path}, as on {side}"),
        Resolved {
            backup: Some(backup),
            ..
        } => format!("Kept {path} from {side}; this Mac's file was copied to {backup}"),
        _ => format!("Kept {path} from {side}"),
    }
}

fn hint(error: &Error) -> Option<&'static str> {
    match error {
        Error::Git {
            command: "clone" | "fetch" | "push",
            stderr,
            ..
        } if SSH_REFUSALS.iter().any(|refusal| stderr.contains(refusal)) => Some(SSH_HINT),
        Error::Git {
            command: "clone" | "fetch" | "push",
            ..
        } => Some(NETWORK_HINT),
        Error::Locked { .. } => Some("Quit the other kumo first."),
        Error::OperationInProgress(_) => Some(
            "Finish or abort it in a terminal in ~/.kumo first, for example with git merge \
             --abort.",
        ),
        Error::RemoteHasDataKey => Some("Choose Sync in the menu, then add the file again."),
        Error::CannotEncode { .. } => Some(CANNOT_ENCODE_HINT),
        _ => None,
    }
}

/// `text` with control characters other than line breaks replaced by `?`.
pub(super) fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::files::AddedFile;
    use crate::tui::testing::{path, resolving_plan};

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
        let report = Report::from_sync(&SyncOutcome::Synced(plan));
        assert_eq!(report.details, ["Sent ~/.a", "Received ~/.b"]);
        assert!(!report.failed);
    }

    #[test]
    fn a_sync_lists_the_versions_it_kept() {
        let report = Report::from_sync(&SyncOutcome::Synced(resolving_plan()));
        assert_eq!(
            report.details,
            [
                "Received ~/.c",
                "Forgot ~/.e",
                "Kept ~/.a from this Mac",
                "Kept ~/.b from the synced version; this Mac's file was copied to ~/.b.kumo-mine",
                "Forgot ~/.d, as on the remote",
            ]
        );
        let merge = Report::from_sync(&SyncOutcome::NonEntryConflict);
        assert_eq!(merge.hint, Some(MERGE_HINT));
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
    fn secrets_name_a_private_key_and_at_most_three_names() {
        let warning = SecretWarning {
            names: ["A", "B", "C", "D", "E"].map(str::to_owned).to_vec(),
            private_key: true,
        };
        assert_eq!(
            secrets(&path("~/.k"), &warning),
            [
                "~/.k is not encrypted and holds a private key.",
                "~/.k is not encrypted and has names that look like secrets: A, B, C and 2 more.",
            ]
        );
        assert_eq!(
            secrets(&path("~/.k"), &SecretWarning::default()),
            Vec::<String>::new()
        );
    }
}

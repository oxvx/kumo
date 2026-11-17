//! What the notes tell the user about an error or the result of a job.

use std::error::Error as _;

use crate::Error;
use crate::fs::home::HomePath;
use crate::ops::files::Applied;
use crate::sync::safety::SecretWarning;
use crate::sync::{Resolved, SyncOutcome, SyncPlan};
use crate::tui::app::{count, side};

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

/// What a cancelled sync or add tells the user.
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
            SyncOutcome::MergeConflict => Self {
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
        let added: Vec<&HomePath> = applied.added.iter().map(|(_, path)| path).collect();
        let untracked: Vec<&HomePath> = applied.untracked.iter().collect();
        let named = |paths: &[&HomePath]| match paths {
            [path] => path.to_string(),
            _ => count(u64::try_from(paths.len()).unwrap_or(u64::MAX), "file"),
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
            (1, 0) => "It is committed on this machine. Sync sends it to the remote.",
            (_, 0) => "They are committed on this machine. Sync sends them to the remote.",
            (0, 1) => {
                "It stays in your home directory. After Sync, your other Macs stop syncing it and \
                 keep their copies."
            }
            (0, _) => {
                "They stay in your home directory. After Sync, your other Macs stop syncing them \
                 and keep their copies."
            }
            _ => {
                "The changes are committed on this machine. Sync sends them to the remote; the \
                 files you stopped tracking stay in your home directory."
            }
        });
        report
    }
}

/// The warnings for `path` added without encryption: a private key, and names that look like
/// secrets, at most three of them named.
pub(super) fn secrets(path: &HomePath, warning: &SecretWarning) -> Vec<String> {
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
pub(super) fn unresolved(plan: &SyncPlan) -> [Vec<&HomePath>; 3] {
    let unresolved = |path: &&HomePath| !plan.resolved.iter().any(|r| r.path == **path);
    [&plan.send, &plan.receive, &plan.forget].map(|paths| paths.iter().filter(unresolved).collect())
}

/// The confirmation's line for `resolved`, padded like the other lines of the plan.
pub(super) fn planned(resolved: &Resolved) -> String {
    let Resolved { path, choice, .. } = resolved;
    let side = side(*choice);
    match resolved {
        Resolved { removed: true, .. } => format!("{:<8}{path}, as on {side}", "forget"),
        Resolved {
            backup: Some(backup),
            ..
        } => format!(
            "{:<8}{path} from {side}; this Mac's file is copied to {backup}",
            "keep"
        ),
        _ => format!("{:<8}{path} from {side}", "keep"),
    }
}

/// The report's line for `resolved`.
fn kept(resolved: &Resolved) -> String {
    let Resolved { path, choice, .. } = resolved;
    let side = side(*choice);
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
pub(crate) mod tests {
    use super::*;
    use crate::sync::Choice;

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

    fn path(p: &str) -> HomePath {
        p.parse().unwrap()
    }

    /// `rel` resolved with `choice`, removed or copied to `backup`.
    pub(crate) fn resolved(
        rel: &str,
        choice: Choice,
        removed: bool,
        backup: Option<&str>,
    ) -> Resolved {
        Resolved {
            path: path(rel),
            choice,
            removed,
            backup: backup.map(path),
        }
    }

    /// Resolves `~/.a` with this Mac's version, `~/.b` with the remote's after copying this
    /// Mac's file, and `~/.d` with the remote's, which removed it.
    pub(crate) fn resolving_plan() -> SyncPlan {
        SyncPlan {
            send: vec![path("~/.a")],
            receive: vec![path("~/.b"), path("~/.c")],
            forget: vec![path("~/.d"), path("~/.e")],
            resolved: vec![
                resolved("~/.a", Choice::Mine, false, None),
                resolved("~/.b", Choice::Theirs, false, Some("~/.b.kumo-mine")),
                resolved("~/.d", Choice::Theirs, true, None),
            ],
            ..Default::default()
        }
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
                "Kept ~/.b from the remote; this Mac's file was copied to ~/.b.kumo-mine",
                "Forgot ~/.d, as on the remote",
            ]
        );
        let merge = Report::from_sync(&SyncOutcome::MergeConflict);
        assert_eq!(merge.hint, Some(MERGE_HINT));
    }

    #[test]
    fn applied_files_are_named_or_counted_with_what_sync_does_next() {
        let id = "000000000002".parse().unwrap();
        let applied = |added: &[&str], untracked: &[&str]| {
            Report::applied(&Applied {
                untracked: untracked.iter().map(|p| path(p)).collect(),
                added: added.iter().map(|p| (id, path(p))).collect(),
            })
        };
        let one = applied(&["~/.a"], &[]);
        assert_eq!(one.message, "Added ~/.a.");
        assert_eq!(one.details, Vec::<String>::new());
        assert_eq!(
            one.hint,
            Some("It is committed on this machine. Sync sends it to the remote.")
        );
        let two = applied(&["~/.a", "~/.b"], &[]);
        assert_eq!(two.message, "Added 2 files.");
        assert_eq!(two.details, ["Added ~/.a", "Added ~/.b"]);
        assert_eq!(
            two.hint,
            Some("They are committed on this machine. Sync sends them to the remote.")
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
                "The changes are committed on this machine. Sync sends them to the remote; the \
                 files you stopped tracking stay in your home directory."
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

//! What the notes tell the user about an error or the result of a job.

use std::error::Error as _;

use crate::Error;
use crate::fs::home::HomePath;
use crate::sync::{Resolved, SyncOutcome, SyncPlan};
use crate::tui::app::side;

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

    pub(crate) fn added(path: &HomePath) -> Self {
        let mut report = Self::done(&format!("Added {path}."));
        report.hint = Some("It is committed on this machine. Sync sends it to the remote.");
        report
    }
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
}

//! What the notes tell the user about an error or the result of a job.

use std::error::Error as _;

use crate::Error;
use crate::fs::home::HomePath;
use crate::sync::SyncOutcome;

/// Stderr lines of ssh that mean it would have had to ask on the terminal.
const SSH_REFUSALS: [&str; 2] = [
    "Permission denied (publickey",
    "Host key verification failed",
];

const SSH_HINT: &str = "kumo cannot ask for an SSH key passphrase or confirm a host key. Add your \
                        key to ssh-agent (ssh-add --apple-use-keychain), or connect to the host \
                        once in a terminal, then try again.";

const NETWORK_HINT: &str = "Check the remote URL and your network, then try again.";

const NOT_RESOLVED_HINT: &str = "kumo cannot resolve this yet.";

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
                let lines = [
                    ("Sent", &plan.send),
                    ("Received", &plan.receive),
                    ("Forgot", &plan.forget),
                ];
                for (label, paths) in lines {
                    report
                        .details
                        .extend(paths.iter().map(|path| format!("{label} {path}")));
                }
                report
            }
            SyncOutcome::LocalConflicts(paths) => Self {
                message: "These files changed both here and on the remote. Nothing was changed."
                    .to_owned(),
                details: paths.iter().map(ToString::to_string).collect(),
                hint: Some(NOT_RESOLVED_HINT),
                failed: true,
            },
            SyncOutcome::MergeConflict => Self {
                message: "git could not merge the remote. The merge was undone and nothing was \
                          pushed."
                    .to_owned(),
                details: Vec::new(),
                hint: Some(NOT_RESOLVED_HINT),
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
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() && c != '\n' { '?' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

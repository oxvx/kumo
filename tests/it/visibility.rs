//! The check of the first run whether anyone can read the remote, with a `curl` and an `ssh` in a
//! temporary folder in place of the real ones.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kumo::Error;
use kumo::proc::Running;
use tempfile::TempDir;

use crate::support::{Answer, Machine, Remote, run_git, write_script};

/// The remote as the machine names it. The `ssh` serves a local remote there.
const URL: &str = "git@github.com:me/data.git";

/// The request that asks about [`URL`].
const ASKED: &str = "https://github.com/me/data.git/info/refs?service=git-upload-pack";

/// What GitHub sends to anyone for a public repository, and the status and content type.
const PUBLIC: (&str, &str) = (
    "001e# service=git-upload-pack\n0000000eversion 2\n0000",
    "200 application/x-git-upload-pack-advertisement",
);

/// What GitHub sends when a repository is private or does not exist.
const NOT_PUBLIC: (&str, &str) = ("Repository not found.", "401 text/plain; charset=UTF-8");

/// Writes its arguments to `args`, one a line, then answers with the file `body` and the last line
/// `last`, or fails when there is none.
const CURL: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" >>"$here/args"
[ -e "$here/hang" ] && { touch "$here/hanging"; sleep 30; }
[ -e "$here/last" ] || { echo "curl: (28) Connection timed out" >&2; exit 28; }
cat "$here/body"
printf '\n%s' "$(cat "$here/last")"
"#;

/// Serves the repository `$1` to git, whatever the host and the path are; only once when the file
/// `once` is there, and never answering again when the file `once-then-hang` is. With version 2 of
/// the protocol, the clone of an empty repository gets the name of its branch.
const SSH: &str = r#"#!/bin/sh
remote=$1
here=$(dirname "$0")
[ -e "$here/once-then-hang" ] && [ -e "$here/connected" ] && { touch "$here/hanging"; sleep 30; }
[ -e "$here/once" ] && [ -e "$here/connected" ] && { echo "Connection refused" >&2; exit 255; }
touch "$here/connected"
for command; do :; done
command=${command%% *}
GIT_PROTOCOL=version=2 exec git "${command#git-}" "$remote"
"#;

/// A machine that reaches `remote` at [`URL`].
struct Fake {
    dir: TempDir,
    machine: Machine,
    remote: Remote,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = |name| dir.path().join(name);
        write_script(&path("curl"), CURL);
        write_script(&path("ssh"), SSH);
        let remote = Remote::new();
        let mut machine = Machine::new("Test A");
        machine.env.curl_env = vec![(
            "PATH".into(),
            format!("{}:/usr/bin:/bin", dir.path().display()).into(),
        )];
        let ssh = format!("'{}' '{}'", path("ssh").display(), remote.url());
        machine.env.git_env.extend([
            ("GIT_SSH_COMMAND".into(), ssh.into()),
            ("GIT_SSH_VARIANT".into(), "simple".into()),
        ]);
        Self {
            dir,
            machine,
            remote,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn answer(&self, (body, last): (&str, &str)) {
        std::fs::write(self.path("body"), body).unwrap();
        std::fs::write(self.path("last"), last).unwrap();
    }

    /// The arguments of the requests so far.
    fn args(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("args"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn assert_nothing_left(&self) {
        assert!(!self.machine.repo().exists());
        assert_eq!(self.machine.leftover_init_dirs(), 0);
    }
}

#[test]
fn a_public_remote_is_refused_before_it_is_cloned() {
    let fake = Fake::new();
    fake.answer(PUBLIC);
    let refused = || {
        let result = fake
            .machine
            .answered_first_run(URL, &Running::default(), []);
        assert!(matches!(result, Err(Error::PublicRemote)), "{result:?}");
        fake.assert_nothing_left();
        assert!(!fake.path("connected").exists());
    };
    refused();
    assert_eq!(fake.remote.run_git(&["for-each-ref"]), "");
    drop(Machine::new("Test B").first_run(&fake.remote));
    refused();
}

#[test]
fn a_remote_that_asks_for_credentials_is_set_up_without_a_warning() {
    let fake = Fake::new();
    fake.answer(NOT_PUBLIC);
    let ctx = fake
        .machine
        .answered_first_run(URL, &Running::default(), [])
        .unwrap();
    assert!(ctx.is_some());
    assert_eq!(
        fake.machine.git().head().unwrap(),
        Some(fake.remote.branch_tip("main"))
    );
}

#[test]
fn the_request_carries_no_credentials_and_follows_no_redirect() {
    let fake = Fake::new();
    fake.answer(PUBLIC);
    let result = fake
        .machine
        .answered_first_run(URL, &Running::default(), []);
    assert!(result.is_err());
    assert_eq!(
        fake.args(),
        [
            "-q",
            "-sS",
            "--proto",
            "=https",
            "--tlsv1.2",
            // The value of `-w` starts with a line break.
            "-w",
            "",
            "%{http_code} %{content_type}",
            "--max-filesize",
            "65536",
            "--max-time",
            "10",
            "--globoff",
            "--connect-timeout",
            "5",
            "-H",
            "Git-Protocol: version=2",
            ASKED,
        ]
    );
}

#[test]
fn an_unknown_visibility_is_told_once_before_the_question_about_the_files() {
    let sign_in = ("<html>Sign in</html>", "200 text/html");
    let (body, last) = PUBLIC;
    let too_large = format!("{body}{}", "0".repeat(64 * 1024));
    for answer in [
        None,
        Some(sign_in),
        Some(("", "500 ")),
        Some((too_large.as_str(), last)),
    ] {
        let fake = Fake::new();
        if let Some(answer) = answer {
            fake.answer(answer);
        }
        let change = |work: &Path| std::fs::write(work.join("README"), "hello\n").unwrap();
        fake.remote.edit(change);
        let ctx = fake
            .machine
            .answered_first_run(
                URL,
                &Running::default(),
                [
                    Answer::VisibilityUnknown,
                    Answer::RemoveFiles(&["README"], true),
                ],
            )
            .unwrap();
        assert!(ctx.is_some());
    }
}

#[test]
fn a_host_with_no_known_https_url_is_told_as_unknown_without_a_request() {
    let fake = Fake::new();
    fake.answer(PUBLIC);
    let ctx = fake
        .machine
        .answered_first_run(
            "git@work:me/data.git",
            &Running::default(),
            [Answer::VisibilityUnknown],
        )
        .unwrap();
    assert!(ctx.is_some());
    assert!(!fake.path("args").exists());
}

#[test]
fn a_stopped_listing_of_the_branches_ends_the_first_run_and_leaves_nothing() {
    let fake = Fake::new();
    fake.answer(NOT_PUBLIC);
    fake.remote
        .edit(|work| std::fs::write(work.join("README"), "hello\n").unwrap());
    std::fs::write(fake.path("once-then-hang"), "").unwrap();
    let running = Running::default();
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        let listing = scope.spawn(|| fake.machine.answered_first_run(URL, &running, []));
        while !fake.path("hanging").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "ls-remote never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        running.stop();
        listing.join().unwrap()
    });
    assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(20));
    fake.assert_nothing_left();
}

#[test]
fn a_missing_curl_leaves_the_visibility_unknown() {
    let mut fake = Fake::new();
    let empty = fake.path("empty");
    std::fs::create_dir(&empty).unwrap();
    fake.machine.env.curl_env = vec![("PATH".into(), empty.into())];
    let ctx = fake
        .machine
        .answered_first_run(URL, &Running::default(), [Answer::VisibilityUnknown])
        .unwrap();
    assert!(ctx.is_some());
}

#[test]
fn a_failed_clone_does_not_tell_of_the_visibility() {
    let fake = Fake::new();
    std::fs::remove_dir_all(fake.remote.path()).unwrap();
    let result = fake
        .machine
        .answered_first_run(URL, &Running::default(), []);
    assert!(
        matches!(
            result,
            Err(Error::Git {
                command: "clone",
                ..
            })
        ),
        "{result:?}"
    );
    fake.assert_nothing_left();
}

#[test]
fn a_remote_that_cannot_list_its_branches_leaves_nothing() {
    let fake = Fake::new();
    fake.answer(NOT_PUBLIC);
    fake.remote
        .edit(|work| std::fs::write(work.join("README"), "hello\n").unwrap());
    std::fs::write(fake.path("once"), "").unwrap();
    let result = fake
        .machine
        .answered_first_run(URL, &Running::default(), []);
    assert!(
        matches!(
            result,
            Err(Error::Git {
                command: "ls-remote",
                ..
            })
        ),
        "{result:?}"
    );
    fake.assert_nothing_left();
}

#[test]
fn a_path_on_this_mac_is_not_asked_about() {
    let fake = Fake::new();
    fake.answer(PUBLIC);
    let file_url = format!("file://{}", fake.remote.url());
    for url in [fake.remote.url(), &file_url] {
        let ctx = fake
            .machine
            .answered_first_run(url, &Running::default(), [])
            .unwrap();
        assert!(ctx.is_some());
        drop(ctx);
        std::fs::remove_dir_all(fake.machine.repo()).unwrap();
    }
    assert!(!fake.path("args").exists());
}

#[test]
fn the_url_that_git_uses_is_asked_about() {
    let mut fake = Fake::new();
    fake.answer(PUBLIC);
    fake.machine
        .add_git_config("url.git@github.com:.insteadOf", "gh:");
    let result = fake
        .machine
        .answered_first_run("gh:me/data", &Running::default(), []);
    assert!(matches!(result, Err(Error::PublicRemote)), "{result:?}");
    assert_eq!(fake.args().last().unwrap(), ASKED);
}

/// `git clone` does not read the configuration of a repository it is run in.
#[test]
fn the_configuration_of_a_repository_in_the_home_folder_is_not_used() {
    let fake = Fake::new();
    fake.answer(PUBLIC);
    let git_env = &fake.machine.env.git_env;
    run_git(fake.machine.home(), git_env, &["init", "--quiet"]);
    let rewrite = ["config", "url.git@work:.insteadOf", "git@github.com:"];
    run_git(fake.machine.home(), git_env, &rewrite);
    let result = fake
        .machine
        .answered_first_run(URL, &Running::default(), []);
    assert!(matches!(result, Err(Error::PublicRemote)), "{result:?}");
    assert_eq!(fake.args().last().unwrap(), ASKED);
}

#[test]
fn an_existing_data_folder_is_refused_before_anything_is_sent() {
    let fake = Fake::new();
    fake.answer(NOT_PUBLIC);
    std::fs::create_dir(fake.machine.repo()).unwrap();
    let result = fake
        .machine
        .answered_first_run(URL, &Running::default(), []);
    assert!(
        matches!(result, Err(Error::DataRepoExists { .. })),
        "{result:?}"
    );
    assert!(!fake.path("args").exists());
    assert!(!fake.path("connected").exists());
    assert_eq!(fake.machine.leftover_init_dirs(), 0);
}

#[test]
fn a_stopped_check_ends_the_first_run_and_leaves_nothing() {
    let fake = Fake::new();
    std::fs::write(fake.path("hang"), "").unwrap();
    let running = Running::default();
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        let checking = scope.spawn(|| fake.machine.answered_first_run(URL, &running, []));
        while !fake.path("hanging").exists() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "curl never started"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        running.stop();
        checking.join().unwrap()
    });
    assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(15));
    assert!(!fake.path("connected").exists());
    fake.assert_nothing_left();
}

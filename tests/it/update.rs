//! Updates of the running program from releases that a `curl` in a temporary folder answers with.

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use kumo::Error;
use kumo::crypto::ContentHash;
use kumo::env::{Clock, Env};
use kumo::proc::Running;
use kumo::update::install::{Updated, install_latest};
use kumo::update::record::Record;
use kumo::update::{Newer, VERSION, check_if_due, newer, skip};
use tempfile::TempDir;

use crate::support::{names_in, write_script};

/// The version of the new release.
const NEW: &str = "99.1.2701010";

/// What the installed program holds before an update.
const OLD_PROGRAM: &[u8] = b"the old program";

/// Answers each URL with a file of the folder it is in: `<file>` is the body and `<file>.status`
/// the HTTP status. Any other URL fails.
const CURL: &str = r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$@" >>"$here/args"
[ "$1" = -q ] || exit 2
for url; do :; done
case $url in
https://api.github.com/repos/oxvx/kumo/releases/latest) file=latest ;;
https://github.com/oxvx/kumo/releases/download/v99.1.2701010/kumo-*-apple-darwin.tar.gz) file=archive ;;
*) echo "curl: (6) Could not resolve host: https://user:password@example.com" >&2; exit 6 ;;
esac
[ -e "$here/$file.hang" ] && { touch "$here/hanging"; sleep 30; }
cat "$here/$file"
printf '\n%s' "$(cat "$here/$file.status")"
"#;

/// A Mac with kumo installed in `bin`, and a GitHub with a release.
struct Fake {
    dir: TempDir,
    env: Env,
}

impl Fake {
    /// The release is [`NEW`], and its program writes that version.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["home", "bin", "github"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let github = dir.path().join("github");
        write_script(&github.join("curl"), CURL);
        let program = dir.path().join("bin/kumo");
        std::fs::write(&program, OLD_PROGRAM).unwrap();
        let path = format!("{}:/usr/bin:/bin", github.display());
        let mut fake = Self {
            env: Env {
                home: dir.path().join("home"),
                clock: Clock::System,
                git_env: Vec::new(),
                curl_env: vec![("PATH".into(), path.into())],
                current_exe: Some(program),
            },
            dir,
        };
        fake.env.clock = Clock::Fixed(fake.env.now());
        fake.release_script(&format!("echo kumo {NEW}"));
        fake
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.path().join(below)
    }

    /// Makes a release whose program is a shell script.
    fn release_script(&self, script: &str) {
        let _ = std::fs::remove_dir_all(self.path("new"));
        std::fs::create_dir(self.path("new")).unwrap();
        write_script(&self.path("new/kumo"), &format!("#!/bin/sh\n{script}\n"));
        self.release_folder();
    }

    /// Makes a release with an archive of what the folder `new` has.
    fn release_folder(&self) {
        let archive = self.path("github/archive");
        let tar = Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(self.path("new"))
            .arg("kumo")
            .status()
            .unwrap();
        assert!(tar.success());
        self.answer("archive", &std::fs::read(&archive).unwrap(), "200");
        self.publish(NEW);
    }

    /// Makes `version`, with the archive as it is now, the latest release.
    fn publish(&self, version: &str) {
        let hash = ContentHash::of(&std::fs::read(self.path("github/archive")).unwrap());
        let assets = ["aarch64", "x86_64"].map(|cpu| {
            format!(r#"{{"name": "kumo-{cpu}-apple-darwin.tar.gz", "digest": "sha256:{hash}"}}"#)
        });
        let json = format!(
            r#"{{"tag_name": "v{version}", "draft": false, "prerelease": false, "assets": [{}]}}"#,
            assets.join(", ")
        );
        self.answer("latest", json.as_bytes(), "200");
    }

    fn answer(&self, file: &str, body: &[u8], status: &str) {
        std::fs::write(self.path(&format!("github/{file}")), body).unwrap();
        std::fs::write(self.path(&format!("github/{file}.status")), status).unwrap();
    }

    fn install(&self) -> kumo::Result<Updated> {
        install_latest(&self.env, &Running::default())
    }

    /// Runs an update, which must fail, and checks that the program is as it was and that nothing
    /// is left behind.
    fn refused(&self) -> Error {
        let error = self.install().unwrap_err();
        self.assert_not_replaced();
        error
    }

    fn assert_not_replaced(&self) {
        assert_eq!(std::fs::read(self.path("bin/kumo")).unwrap(), OLD_PROGRAM);
        self.assert_nothing_left();
    }

    fn assert_nothing_left(&self) {
        assert_eq!(names_in(&self.path("bin")), ["kumo"]);
        assert_eq!(names_in(&self.env.paths().tmp), Vec::<String>::new());
    }

    fn check(&self) {
        check_if_due(&self.env, &Running::default());
    }

    fn requests(&self) -> usize {
        std::fs::read_to_string(self.path("github/args"))
            .map_or(0, |args| args.lines().filter(|&arg| arg == "-q").count())
    }

    fn later(&mut self, by: Duration) {
        let now = self.env.now();
        self.env.clock = Clock::Fixed(now + by);
    }
}

fn bad_release(error: &Error) -> &'static str {
    match error {
        Error::BadRelease(reason) => reason,
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_update_replaces_the_program() {
    let fake = Fake::new();
    let program = fake.path("bin/kumo").canonicalize().unwrap();
    assert_eq!(
        fake.install().unwrap(),
        Updated::Installed {
            version: NEW.parse().unwrap(),
            program: program.clone(),
        }
    );
    fake.assert_nothing_left();
    let mode = std::fs::metadata(&program).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    let out = Command::new(&program).arg("--version").output().unwrap();
    assert_eq!(out.stdout, format!("kumo {NEW}\n").as_bytes());
    assert_eq!(Record::load(&fake.env).latest, Some(NEW.parse().unwrap()));
}

#[test]
fn an_update_through_a_symlink_replaces_the_file_it_points_to() {
    let mut fake = Fake::new();
    let link = fake.path("home/kumo");
    symlink("../bin/kumo", &link).unwrap();
    fake.env.current_exe = Some(link.clone());
    fake.install().unwrap();
    assert!(link.is_symlink());
    assert_ne!(std::fs::read(fake.path("bin/kumo")).unwrap(), OLD_PROGRAM);
}

#[test]
fn a_release_that_is_not_newer_is_not_downloaded() {
    let fake = Fake::new();
    for version in [VERSION, "0.0.1"] {
        fake.publish(version);
        assert_eq!(fake.install().unwrap(), Updated::UpToDate);
        fake.assert_not_replaced();
        let latest = Record::load(&fake.env).latest;
        assert_eq!(latest, Some(version.parse().unwrap()));
    }
    assert_eq!(fake.requests(), 2);
}

#[test]
fn a_failed_request_is_told_apart_by_its_status() {
    let fake = Fake::new();
    for file in ["latest", "archive"] {
        let answered = std::fs::read(fake.path(&format!("github/{file}"))).unwrap();
        let refused = |status| {
            fake.answer(file, &answered, status);
            fake.refused()
        };
        assert!(matches!(refused("403"), Error::RateLimited));
        assert!(matches!(refused("429"), Error::RateLimited));
        match refused("404") {
            Error::ReleaseNotFound => assert_eq!(file, "latest"),
            Error::BadRelease("its file cannot be found on GitHub") => assert_eq!(file, "archive"),
            other => panic!("{file}: {other:?}"),
        }
        assert!(matches!(
            refused("500"),
            Error::DownloadFailed { reason } if reason == "HTTP status 500"
        ));
        fake.answer(file, &answered, "200");
    }
}

#[test]
fn each_request_stays_on_https_and_gives_up_on_a_stalled_download() {
    let fake = Fake::new();
    fake.install().unwrap();
    let args = std::fs::read_to_string(fake.path("github/args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let requests: Vec<_> = args.chunk_by(|_, &next| next != "-q").collect();
    let archive = format!(
        "https://github.com/oxvx/kumo/releases/download/v{NEW}/kumo-{}-apple-darwin.tar.gz",
        std::env::consts::ARCH
    );
    let expected = |max_bytes, max_time, url| {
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
            max_bytes,
            "--max-time",
            max_time,
            "-L",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "5",
            "--connect-timeout",
            "10",
            "--speed-limit",
            "1024",
            "--speed-time",
            "30",
            url,
        ]
    };
    let latest = "https://api.github.com/repos/oxvx/kumo/releases/latest";
    assert_eq!(
        requests,
        [
            expected("1048576", "15", latest),
            expected("33554432", "1800", &archive),
        ]
    );
}

/// The `curl` of macOS, with a proxy on this machine that nothing listens at, so that no request
/// leaves it.
#[test]
fn the_curl_of_macos_accepts_the_options() {
    let mut fake = Fake::new();
    fake.env.curl_env = [
        ("PATH", "/usr/bin:/bin"),
        ("https_proxy", "http://127.0.0.1:1"),
        ("no_proxy", ""),
        ("NO_PROXY", ""),
    ]
    .map(|(name, value)| (name.into(), value.into()))
    .to_vec();
    match fake.refused() {
        Error::DownloadFailed { reason } => assert!(reason.contains("(7)"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_curl_that_fails_or_is_missing_is_an_error() {
    let mut fake = Fake::new();
    write_script(
        &fake.path("github/curl"),
        &CURL.replace("api.github.com", "other.example.com"),
    );
    match fake.refused() {
        Error::DownloadFailed { reason } => {
            assert!(reason.contains("Could not resolve host"), "{reason}");
            assert!(!reason.contains("password"), "{reason}");
        }
        other => panic!("{other:?}"),
    }

    let empty = fake.path("home").into_os_string();
    fake.env.curl_env = vec![("PATH".into(), empty)];
    assert!(matches!(
        fake.refused(),
        Error::ToolSpawn {
            program: "curl",
            ..
        }
    ));
}

#[test]
fn an_archive_with_another_sha256_is_refused() {
    let fake = Fake::new();
    let archive = std::fs::read(fake.path("github/archive")).unwrap();
    let mut changed = archive.clone();
    *changed.last_mut().unwrap() ^= 1;
    for bytes in [&changed, &archive[..archive.len() / 2], b""] {
        fake.answer("archive", bytes, "200");
        assert_eq!(
            bad_release(&fake.refused()),
            "its file does not match its SHA-256"
        );
    }
}

#[test]
fn an_archive_without_the_program_as_a_file_is_refused() {
    let fake = Fake::new();
    let kumo = fake.path("new/kumo");
    let secret = fake.path("home/secret");
    std::fs::write(&secret, "secret").unwrap();

    let refused = |make: &dyn Fn()| {
        let _ = std::fs::remove_file(&kumo);
        let _ = std::fs::remove_dir_all(&kumo);
        make();
        fake.release_folder();
        assert_eq!(
            bad_release(&fake.refused()),
            "its archive cannot be unpacked"
        );
    };
    refused(&|| symlink(&secret, &kumo).unwrap());
    refused(&|| {
        std::fs::create_dir(&kumo).unwrap();
        std::fs::write(kumo.join("kumo"), "inside").unwrap();
    });
    refused(&|| std::fs::write(&kumo, "").unwrap());

    // The SHA-256 matches, but the archive ends early or is not one.
    std::fs::remove_file(&kumo).unwrap();
    let noise: Vec<u8> = (0..200_000_u32)
        .flat_map(|n| {
            *ContentHash::of(&n.to_le_bytes())
                .to_string()
                .as_bytes()
                .first_chunk::<8>()
                .unwrap()
        })
        .collect();
    std::fs::write(&kumo, noise).unwrap();
    fake.release_folder();
    let archive = std::fs::read(fake.path("github/archive")).unwrap();
    for bytes in [&archive[..archive.len() / 2], b"not an archive"] {
        fake.answer("archive", bytes, "200");
        fake.publish(NEW);
        assert_eq!(
            bad_release(&fake.refused()),
            "its archive cannot be unpacked"
        );
    }
}

#[test]
fn a_download_past_its_limit_is_refused() {
    let fake = Fake::new();
    for excess in [1, 1024] {
        fake.answer("latest", &vec![b' '; 1024 * 1024 + excess], "200");
        assert!(
            matches!(
                fake.refused(),
                Error::DownloadFailed { reason } if reason == "the file is too large"
            ),
            "{excess}"
        );
    }
}

#[test]
fn a_program_that_does_not_run_or_is_another_version_is_refused() {
    let fake = Fake::new();
    let not_run = "its program does not run on this Mac";
    for (script, reason) in [
        ("exit 1", not_run),
        ("kill -KILL $$", not_run),
        ("yes", not_run),
        ("echo kumo 99.1.2701011", "its program is another version"),
        ("exit 0", "its program is another version"),
    ] {
        fake.release_script(script);
        assert_eq!(bad_release(&fake.refused()), reason, "{script}");
    }

    std::fs::write(fake.path("new/kumo"), [0xcf, 0xfa, 0xed, 0xfe, 0, 0]).unwrap();
    fake.release_folder();
    assert_eq!(bad_release(&fake.refused()), not_run);
}

#[test]
fn a_folder_that_cannot_be_written_is_told_before_the_download() {
    let fake = Fake::new();
    let bin = fake.path("bin");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o555)).unwrap();
    let error = fake.install().unwrap_err();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(
            &error,
            Error::Io {
                action: "create",
                ..
            }
        ),
        "{error:?}"
    );
    fake.assert_not_replaced();
    assert_eq!(fake.requests(), 1);
}

#[test]
fn a_program_that_cannot_be_found_is_an_error() {
    let mut fake = Fake::new();
    for exe in [None, Some(fake.path("bin/gone"))] {
        fake.env.current_exe = exe;
        assert!(matches!(fake.refused(), Error::Io { action: "find", .. }));
    }
}

#[test]
fn a_stopped_update_replaces_nothing() {
    let fake = Fake::new();
    std::fs::write(fake.path("github/archive.hang"), "").unwrap();
    let running = Running::default();
    let started = Instant::now();
    let result = std::thread::scope(|scope| {
        let update = scope.spawn(|| install_latest(&fake.env, &running));
        while !fake.path("github/hanging").exists() {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        running.stop();
        update.join().unwrap()
    });
    assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(20));
    fake.assert_not_replaced();
}

#[test]
fn an_update_stopped_during_the_last_check_replaces_nothing() {
    let fake = Fake::new();
    let checking = fake.path("checking");
    let stopped = fake.path("stopped");
    // The program ignores the stop, and names the right version after it.
    fake.release_script(&format!(
        "trap '' TERM; touch '{}'; i=0; while [ ! -e '{}' ] && [ $i -lt 100 ]; do sleep 0.1; \
         i=$((i + 1)); done; echo kumo {NEW}",
        checking.display(),
        stopped.display()
    ));
    let running = Running::default();
    let result = std::thread::scope(|scope| {
        let update = scope.spawn(|| install_latest(&fake.env, &running));
        let started = Instant::now();
        while !checking.exists() {
            assert!(started.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        running.stop();
        std::fs::write(&stopped, "").unwrap();
        update.join().unwrap()
    });
    assert!(matches!(result, Err(Error::Quitting)), "{result:?}");
    fake.assert_not_replaced();
}

#[test]
fn a_folder_that_is_not_kumos_stops_the_check_and_is_left_alone() {
    let fake = Fake::new();
    let root = fake.env.paths().root;
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("notes"), "mine").unwrap();
    fake.check();
    assert_eq!(fake.requests(), 0);
    assert!(skip(&fake.env, NEW.parse().unwrap()).is_err());
    let error = fake.install().unwrap_err();
    assert!(matches!(error, Error::LocalNotADataRepo), "{error:?}");
    assert_eq!(names_in(&root), ["notes"]);
}

#[test]
fn a_check_is_recorded_through_a_link_at_the_folder_of_kumo() {
    let fake = Fake::new();
    let real = fake.path("real");
    std::fs::create_dir(&real).unwrap();
    symlink(&real, fake.env.paths().root).unwrap();
    fake.check();
    fake.check();
    assert_eq!(fake.requests(), 1);
    assert!(newer(&fake.env).is_some());
    assert!(real.join("update.json").is_file());
}

#[test]
fn an_update_does_not_follow_a_link_at_the_folder_of_temporary_files() {
    let fake = Fake::new();
    let paths = fake.env.paths();
    std::fs::create_dir(&paths.root).unwrap();
    std::fs::write(paths.root.join(".gitignore"), "*\n").unwrap();
    let outside = fake.path("outside");
    std::fs::create_dir(&outside).unwrap();
    symlink(&outside, &paths.tmp).unwrap();
    let error = fake.install().unwrap_err();
    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    // Only the version was asked for, not the archive.
    assert_eq!(fake.requests(), 1);
    assert_eq!(names_in(&outside), Vec::<String>::new());
}

#[test]
fn a_check_is_made_once_a_day_and_used_later() {
    let mut fake = Fake::new();
    assert_eq!(newer(&fake.env), None);
    fake.check();
    let found = Newer {
        version: NEW.parse().unwrap(),
        ask: true,
    };
    assert_eq!(newer(&fake.env), Some(found));
    fake.later(Duration::from_secs(24 * 60 * 60 - 1));
    fake.check();
    assert_eq!(fake.requests(), 1);
    fake.later(Duration::from_secs(1));
    fake.check();
    assert_eq!(fake.requests(), 2);

    skip(&fake.env, found.version).unwrap();
    assert_eq!(
        newer(&fake.env),
        Some(Newer {
            ask: false,
            ..found
        })
    );
    fake.assert_not_replaced();
}

#[test]
fn a_failed_check_waits_a_day_and_keeps_what_was_found() {
    let mut fake = Fake::new();
    fake.check();
    let found = newer(&fake.env);
    fake.later(Duration::from_secs(24 * 60 * 60));
    fake.answer("latest", b"", "403");
    fake.check();
    fake.check();
    assert_eq!(fake.requests(), 2);
    assert_eq!(newer(&fake.env), found);
}

#[test]
fn a_release_taken_back_is_no_longer_offered() {
    let mut fake = Fake::new();
    fake.check();
    fake.later(Duration::from_secs(24 * 60 * 60));
    fake.publish("0.0.1");
    fake.check();
    assert_eq!(newer(&fake.env), None);
}

#[test]
fn a_stopped_check_is_not_recorded() {
    let fake = Fake::new();
    let running = Running::default();
    running.stop();
    check_if_due(&fake.env, &running);
    assert!(!fake.env.paths().root.exists());
}

#[test]
fn a_record_that_cannot_be_read_is_replaced_by_the_next_check() {
    let fake = Fake::new();
    fake.check();
    let file = fake.env.paths().update;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    for broken in ["", "{", r#"{"unknown": 1}"#, r#"{"latest": "x"}"#] {
        std::fs::write(&file, broken).unwrap();
        assert_eq!(newer(&fake.env), None);
        fake.check();
        assert!(newer(&fake.env).is_some());
    }
    let now = fake.env.now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert_eq!(Record::load(&fake.env).last_checked, Some(now));
}

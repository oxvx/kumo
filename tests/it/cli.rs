use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStringExt;
use std::process::{Command, Output};

fn kumo(args: &[&str]) -> Output {
    kumo_with_home(args, None)
}

fn kumo_with_home(args: &[&str], home: Option<&OsStr>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kumo"));
    cmd.args(args).env_clear();
    if let Some(home) = home {
        cmd.env("HOME", home);
    }
    cmd.output().expect("run kumo")
}

#[test]
fn needs_an_absolute_home() {
    for home in [None, Some(OsStr::new("relative"))] {
        let out = kumo_with_home(&[], home);
        assert_eq!(out.status.code(), Some(1), "{home:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("HOME"));
    }
}

#[test]
fn refuses_to_run_without_a_terminal() {
    let home = tempfile::tempdir().unwrap();
    let out = kumo_with_home(&[], Some(home.path().as_os_str()));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("kumo: stdin and stdout must be a terminal"),
        "{stderr}"
    );
    assert!(!home.path().join(".kumo").exists());
}

#[test]
fn prints_version() {
    let expected = format!("kumo {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-v"] {
        let out = kumo(&[flag]);
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }
}

#[test]
fn prints_usage_without_a_home() {
    for flag in ["--help", "-h"] {
        let out = kumo_with_home(&[flag], None);
        assert!(out.status.success(), "{flag}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.starts_with("Usage: kumo [--version | --help]\n"),
            "{stdout}"
        );
        assert!(
            stdout.contains("  -h, --help     Print this help\n"),
            "{stdout}"
        );
        assert!(out.stderr.is_empty(), "{flag}");
    }
}

#[test]
fn rejects_unknown_arguments() {
    let out = kumo(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--bogus"));
}

#[test]
fn rejects_arguments_that_are_not_utf8() {
    let arg = OsString::from_vec(vec![b'-', 0xff]);
    let out = Command::new(env!("CARGO_BIN_EXE_kumo"))
        .arg(arg)
        .env_clear()
        .output()
        .expect("run kumo");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("-\u{fffd}"));
}

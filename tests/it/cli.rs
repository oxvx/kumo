use std::process::{Command, Output};

fn kumo(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_kumo"))
        .args(args)
        .env_clear()
        .output()
        .expect("run kumo")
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
fn rejects_unknown_arguments() {
    let out = kumo(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--bogus"));
}

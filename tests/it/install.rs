//! `install.sh` with a `curl` in a temporary folder, a temporary HOME and a shell script in place
//! of kumo.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use kumo::crypto::ContentHash;
use tempfile::TempDir;

const SCRIPT: &str = include_str!("../../install.sh");

const SYSTEM_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

/// Answers each URL below `releases/` with the file of that path in the folder it is in, and fails
/// as `curl -f` does when there is none.
const CURL: &str = r#"#!/bin/sh
here=$(dirname "$0")
[ "$1" = -q ] || exit 2
while [ $# -gt 1 ]; do
    [ "$1" = -o ] && out=$2
    shift
done
file=$here/${1#https://github.com/oxvx/kumo/releases/}
[ -f "$file" ] || { echo "curl: (22) The requested URL returned error: 404" >&2; exit 22; }
cp "$file" "$out"
"#;

struct Fake {
    dir: TempDir,
}

impl Fake {
    /// The latest release is 0.2.2701010, and 0.1.2612280 is there too.
    fn new() -> Self {
        let fake = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(fake.path("home")).unwrap();
        std::fs::create_dir(fake.path("web")).unwrap();
        fake.write_executable("web/curl", CURL);
        fake.release("latest/download", "echo kumo 0.2.2701010");
        fake.release("download/v0.1.2612280", "echo kumo 0.1.2612280");
        fake
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.path().join(below)
    }

    fn installed(&self) -> PathBuf {
        self.path("home/.local/bin/kumo")
    }

    fn write_executable(&self, below: &str, text: &str) {
        let path = self.path(below);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Makes the release at `web/<at>`, whose program is a shell script.
    fn release(&self, at: &str, script: &str) {
        self.write_executable("new/kumo", &format!("#!/bin/sh\n{script}\n"));
        std::fs::create_dir_all(self.path(&format!("web/{at}"))).unwrap();
        for cpu in ["aarch64", "x86_64"] {
            let archive = self.path(&format!("web/{at}/kumo-{cpu}-apple-darwin.tar.gz"));
            let made = Command::new("/usr/bin/tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(self.path("new"))
                .arg("kumo")
                .status()
                .unwrap();
            assert!(made.success());
            let hash = ContentHash::of(&std::fs::read(&archive).unwrap());
            let line = format!("{hash}  kumo-{cpu}-apple-darwin.tar.gz\n");
            std::fs::write(archive.with_extension("gz.sha256"), line).unwrap();
        }
    }

    /// The command that runs `script` as `curl … | sh -s -- <args>` does, with the folders of
    /// `path` in the PATH after that of the `curl`.
    fn command(&self, script: &str, args: &[&str], path: &str) -> Command {
        let script_file = self.path("script");
        std::fs::write(&script_file, script).unwrap();
        let path = format!("{}:{path}", self.path("web").display());
        let mut command = Command::new("/bin/sh");
        command
            .args(["-s", "--"])
            .args(args)
            .env("HOME", self.path("home"))
            .env("PATH", path)
            .stdin(Stdio::from(std::fs::File::open(script_file).unwrap()));
        command
    }

    fn run_script(&self, script: &str, args: &[&str], path: &str) -> Output {
        self.command(script, args, path).output().unwrap()
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_script(SCRIPT, args, SYSTEM_PATH)
    }

    /// The names in `~/.local/bin`.
    fn bin(&self) -> Vec<String> {
        std::fs::read_dir(self.path("home/.local/bin"))
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn installed_version(&self) -> String {
        let out = Command::new(self.installed())
            .arg("--version")
            .output()
            .unwrap();
        text(&out.stdout)
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The `sh` of macOS takes the first byte of a character that is not ASCII as part of the name of a
/// variable before it.
#[test]
fn the_script_is_ascii() {
    assert!(SCRIPT.is_ascii());
}

#[test]
fn the_latest_release_is_installed_and_replaces_another() {
    let fake = Fake::new();
    for _ in 0..2 {
        let out = fake.run(&[]);
        assert!(out.status.success(), "{out:?}");
        let said = text(&out.stdout);
        assert!(said.contains("Installed kumo 0.2.2701010 in "), "{said}");
        assert!(said.contains("is not in your PATH"), "{said}");
        assert!(
            said.contains("export PATH=\"$HOME/.local/bin:$PATH\""),
            "{said}"
        );
        assert_eq!(fake.installed_version(), "kumo 0.2.2701010\n");
        assert_eq!(fake.bin(), ["kumo"]);
    }
}

#[test]
fn an_earlier_version_can_be_installed() {
    let fake = Fake::new();
    assert!(fake.run(&[]).status.success());
    let out = fake.run(&["v0.1.2612280"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fake.installed_version(), "kumo 0.1.2612280\n");

    for bad in ["0.1.2612280", "latest", "v1.2.3/../x", "../x", "v1 2"] {
        let out = fake.run(&[bad]);
        assert!(!out.status.success(), "{bad}");
        assert!(text(&out.stderr).contains("not a version"), "{out:?}");
    }
    let out = fake.run(&["v9.9.9"]);
    assert!(text(&out.stderr).contains("cannot download"), "{out:?}");
    assert!(!fake.run(&["v0.1.2612280", "x"]).status.success());
    assert_eq!(fake.installed_version(), "kumo 0.1.2612280\n");
    assert_eq!(fake.bin(), ["kumo"]);
}

#[test]
fn a_release_that_does_not_match_or_run_is_not_installed() {
    let fake = Fake::new();
    assert!(fake.run(&["v0.1.2612280"]).status.success());
    let refused = |reason: &str| {
        let out = fake.run(&[]);
        assert!(!out.status.success(), "{out:?}");
        assert!(text(&out.stderr).contains(reason), "{out:?}");
        assert_eq!(fake.installed_version(), "kumo 0.1.2612280\n");
        assert_eq!(fake.bin(), ["kumo"]);
    };
    fake.release("latest/download", "exit 1");
    refused("does not run on this Mac");
    // As an empty program does.
    fake.release("latest/download", "exit 0");
    refused("does not run on this Mac");
    for cpu in ["aarch64", "x86_64"] {
        let sum = format!("web/latest/download/kumo-{cpu}-apple-darwin.tar.gz.sha256");
        std::fs::write(fake.path(&sum), "").unwrap();
    }
    refused("does not match its SHA-256");
    fake.write_executable("web/shasum", "#!/bin/sh\nexit 1\n");
    refused("does not match its SHA-256");
}

#[test]
fn a_home_that_is_not_an_absolute_path_is_refused() {
    let fake = Fake::new();
    for home in [None, Some(""), Some("home")] {
        let mut command = fake.command(SCRIPT, &[], SYSTEM_PATH);
        command.current_dir(fake.dir.path()).env_remove("HOME");
        if let Some(home) = home {
            command.env("HOME", home);
        }
        let out = command.output().unwrap();
        assert!(!out.status.success(), "{home:?}");
        assert_eq!(
            text(&out.stderr),
            "install.sh: HOME must be an absolute path\n"
        );
        assert!(!fake.path("home/.local").exists(), "{home:?}");
    }
}

#[test]
fn the_path_is_checked() {
    let fake = Fake::new();
    let bin = fake.path("home/.local/bin");
    let out = fake.run_script(SCRIPT, &[], &format!("{}:{SYSTEM_PATH}", bin.display()));
    let said = text(&out.stdout);
    assert!(!said.contains("PATH"), "{said}");

    fake.write_executable("other/kumo", "#!/bin/sh\n");
    let path = format!(
        "{}:{}:{SYSTEM_PATH}",
        fake.path("other").display(),
        bin.display()
    );
    let said = text(&fake.run_script(SCRIPT, &[], &path).stdout);
    let first = fake.path("other/kumo");
    assert!(
        said.contains(&format!("runs {}", first.display())),
        "{said}"
    );
}

#[test]
fn a_script_cut_short_installs_nothing() {
    let fake = Fake::new();
    let whole = SCRIPT.trim_end().len();
    let last_line = SCRIPT.rfind("{ main \"$@\"; }").unwrap();
    for cut in (0..last_line).step_by(97).chain(last_line..whole) {
        fake.run_script(&SCRIPT[..cut], &[], SYSTEM_PATH);
        assert!(
            !fake.path("home/.local").exists(),
            "cut at {cut} of {whole}"
        );
    }
}

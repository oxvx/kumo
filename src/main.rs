use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use kumo::crypto::kdf::KdfParams;
use kumo::env::{Clock, Env};
use kumo::tui::Appearance;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(PartialEq, Eq, Debug)]
enum Cli {
    Version,
    Run,
}

/// An argument kumo does not accept.
#[derive(PartialEq, Eq, Debug)]
struct UnknownArg(String);

/// Writes the argument escaped with `str::escape_debug`.
impl fmt::Display for UnknownArg {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown argument '{}'", self.0.escape_debug())
    }
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Cli, UnknownArg> {
    let unknown = |arg: OsString| UnknownArg(arg.to_string_lossy().into_owned());
    let Some(first) = args.next() else {
        return Ok(Cli::Run);
    };
    if first != "--version" && first != "-v" {
        return Err(unknown(first));
    }
    match args.next() {
        None => Ok(Cli::Version),
        Some(extra) => Err(unknown(extra)),
    }
}

/// Light when `KUMO_THEME` is `light`, otherwise dark.
fn appearance(kumo_theme: Option<&OsStr>) -> Appearance {
    if kumo_theme == Some(OsStr::new("light")) {
        Appearance::Light
    } else {
        Appearance::Dark
    }
}

/// The process inputs, or `None` when `HOME` is not an absolute path.
fn env_from(home: Option<OsString>, current_exe: Option<PathBuf>) -> Option<Env> {
    let home = PathBuf::from(home?);
    home.is_absolute().then(|| Env {
        home,
        clock: Clock::System,
        git_env: Vec::new(),
        current_exe,
    })
}

fn main() -> ExitCode {
    match parse(std::env::args_os().skip(1)) {
        Ok(Cli::Version) => {
            println!("kumo {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Run) => {
            let Some(env) = env_from(std::env::var_os("HOME"), std::env::current_exe().ok()) else {
                eprintln!("kumo: HOME must be an absolute path");
                return ExitCode::FAILURE;
            };
            let hostname = gethostname::gethostname().to_string_lossy().into_owned();
            let appearance = appearance(std::env::var_os("KUMO_THEME").as_deref());
            match kumo::tui::run(&env, KdfParams::default(), &hostname, appearance) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("kumo: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(unknown) => {
            eprintln!("kumo: {unknown}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Cli, UnknownArg> {
        parse(args.iter().map(OsString::from))
    }

    fn unknown(arg: &str) -> Result<Cli, UnknownArg> {
        Err(UnknownArg(arg.to_owned()))
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(parsed(&[]), Ok(Cli::Run));
        assert_eq!(parsed(&["--version"]), Ok(Cli::Version));
        assert_eq!(parsed(&["-v"]), Ok(Cli::Version));
        assert_eq!(parsed(&["--help"]), unknown("--help"));
        assert_eq!(parsed(&["--version", "x"]), unknown("x"));
        assert_eq!(parsed(&["sync"]), unknown("sync"));
    }

    #[test]
    fn arguments_that_are_not_utf8_are_unknown() {
        use std::os::unix::ffi::OsStringExt;
        let arg = OsString::from_vec(vec![b'-', 0xff]);
        assert_eq!(parse([arg].into_iter()), unknown("-\u{fffd}"));
    }

    #[test]
    fn unknown_arguments_are_shown_with_control_characters_escaped() {
        assert_eq!(
            UnknownArg("\u{1b}[2J".to_owned()).to_string(),
            "unknown argument '\\u{1b}[2J'"
        );
    }

    #[test]
    fn only_light_chooses_the_light_theme() {
        assert_eq!(appearance(Some(OsStr::new("light"))), Appearance::Light);
        for other in [None, Some("dark"), Some("Light"), Some("")] {
            assert_eq!(appearance(other.map(OsStr::new)), Appearance::Dark);
        }
    }

    #[test]
    fn home_must_be_absolute() {
        for bad in [None, Some(""), Some("relative")] {
            assert!(env_from(bad.map(OsString::from), None).is_none(), "{bad:?}");
        }
        let exe = PathBuf::from("/bin/kumo");
        let env = env_from(Some(OsString::from("/abs")), Some(exe.clone())).unwrap();
        assert_eq!(env.home, PathBuf::from("/abs"));
        assert_eq!(env.clock, Clock::System);
        assert_eq!(env.current_exe, Some(exe));
        let env = env_from(Some(OsString::from("/abs")), None).unwrap();
        assert_eq!(env.current_exe, None);
    }
}

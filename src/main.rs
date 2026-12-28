use std::ffi::OsString;
use std::fmt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use kumo::crypto::kdf::KdfParams;
use kumo::env::{Clock, Env};
use kumo::tui::Exit;
use kumo::update::VERSION;

const USAGE: &str = "Usage: kumo [--version | --help]

Syncs your dotfiles between your Macs through your own git repository.
Run kumo without arguments in a terminal to open it.

Options:
  -v, --version  Print the version
  -h, --help     Print this help";

#[derive(PartialEq, Eq, Debug)]
enum Cli {
    Version,
    Help,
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
    let cli = match first.to_str() {
        Some("--version" | "-v") => Cli::Version,
        Some("--help" | "-h") => Cli::Help,
        _ => return Err(unknown(first)),
    };
    match args.next() {
        None => Ok(cli),
        Some(extra) => Err(unknown(extra)),
    }
}

/// The process inputs, or `None` when `HOME` is not an absolute path.
fn env_from(home: Option<OsString>, current_exe: Option<PathBuf>) -> Option<Env> {
    let home = PathBuf::from(home?);
    home.is_absolute().then(|| Env {
        home,
        clock: Clock::System,
        git_env: Vec::new(),
        curl_env: Vec::new(),
        current_exe,
    })
}

fn main() -> ExitCode {
    match parse(std::env::args_os().skip(1)) {
        Ok(Cli::Version) => {
            println!("kumo {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Run) => {
            let Some(env) = env_from(std::env::var_os("HOME"), std::env::current_exe().ok()) else {
                eprintln!("kumo: HOME must be an absolute path");
                return ExitCode::FAILURE;
            };
            let hostname = gethostname::gethostname().to_string_lossy().into_owned();
            let in_terminal_app =
                std::env::var_os("TERM_PROGRAM").is_some_and(|name| name == "Apple_Terminal");
            match kumo::tui::run(&env, KdfParams::default(), &hostname, in_terminal_app) {
                Ok(Exit::Quit) => ExitCode::SUCCESS,
                Ok(Exit::Restart(program)) => {
                    let e = Command::new(program).exec();
                    eprintln!(
                        "kumo: updated, but the new kumo did not start: {e}. Start kumo again."
                    );
                    ExitCode::FAILURE
                }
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
        assert_eq!(parsed(&["--help"]), Ok(Cli::Help));
        assert_eq!(parsed(&["-h"]), Ok(Cli::Help));
        assert_eq!(parsed(&["--version", "x"]), unknown("x"));
        assert_eq!(parsed(&["--help", "x"]), unknown("x"));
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

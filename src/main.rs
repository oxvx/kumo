use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use kumo::crypto::kdf::KdfParams;
use kumo::env::{Clock, Env};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq, Eq)]
enum Cli {
    Version,
    Run,
}

/// An argument kumo does not accept.
#[derive(Debug, PartialEq, Eq)]
struct UnknownArg(String);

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

/// The process inputs, or `None` when `HOME` is not an absolute path.
fn env_from(home: Option<OsString>) -> Option<Env> {
    let home = PathBuf::from(home?);
    home.is_absolute().then(|| Env {
        home,
        clock: Clock::System,
        git_env: Vec::new(),
    })
}

fn main() -> ExitCode {
    match parse(std::env::args_os().skip(1)) {
        Ok(Cli::Version) => {
            println!("kumo {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Run) => {
            let Some(env) = env_from(std::env::var_os("HOME")) else {
                eprintln!("kumo: HOME must be an absolute path");
                return ExitCode::FAILURE;
            };
            let hostname = gethostname::gethostname().to_string_lossy().into_owned();
            match kumo::tui::run(&env, KdfParams::default(), &hostname) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("kumo: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Err(UnknownArg(arg)) => {
            eprintln!("kumo: unknown argument '{arg}'");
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
    fn home_must_be_absolute() {
        for bad in [None, Some(""), Some("relative")] {
            assert!(env_from(bad.map(OsString::from)).is_none(), "{bad:?}");
        }
        let env = env_from(Some(OsString::from("/abs"))).unwrap();
        assert_eq!(env.home, PathBuf::from("/abs"));
        assert_eq!(env.clock, Clock::System);
    }
}

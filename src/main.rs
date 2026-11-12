use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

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

fn parse(mut args: impl Iterator<Item = String>) -> Result<Cli, UnknownArg> {
    let Some(first) = args.next() else {
        return Ok(Cli::Run);
    };
    if first != "--version" && first != "-v" {
        return Err(UnknownArg(first));
    }
    match args.next() {
        None => Ok(Cli::Version),
        Some(extra) => Err(UnknownArg(extra)),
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
    match parse(std::env::args().skip(1)) {
        Ok(Cli::Version) => {
            println!("kumo {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Run) => {
            let Some(_env) = env_from(std::env::var_os("HOME")) else {
                eprintln!("kumo: HOME must be an absolute path");
                return ExitCode::FAILURE;
            };
            println!("kumo {VERSION}: not implemented yet");
            ExitCode::SUCCESS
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

    fn run(args: &[&str]) -> Result<Cli, UnknownArg> {
        parse(args.iter().map(|s| (*s).to_owned()))
    }

    fn unknown(arg: &str) -> Result<Cli, UnknownArg> {
        Err(UnknownArg(arg.to_owned()))
    }

    #[test]
    fn parses_arguments() {
        assert_eq!(run(&[]), Ok(Cli::Run));
        assert_eq!(run(&["--version"]), Ok(Cli::Version));
        assert_eq!(run(&["-v"]), Ok(Cli::Version));
        assert_eq!(run(&["--help"]), unknown("--help"));
        assert_eq!(run(&["--version", "x"]), unknown("x"));
        assert_eq!(run(&["sync"]), unknown("sync"));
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

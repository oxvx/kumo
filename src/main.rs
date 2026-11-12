use std::process::ExitCode;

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

fn main() -> ExitCode {
    match parse(std::env::args().skip(1)) {
        Ok(Cli::Version) => {
            println!("kumo {VERSION}");
            ExitCode::SUCCESS
        }
        Ok(Cli::Run) => {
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
}

//! Runs `curl` for one HTTPS request.

use std::io;
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::env::Env;
use crate::proc::{Limited, Limits, Running};

/// `curl` options of every request. `-q` must come first: it leaves out the user's `.curlrc`.
/// `-w` writes a line with the HTTP status and the content type after the body.
const ARGS: [&str; 8] = [
    "-q",
    "-sS",
    "--proto",
    "=https",
    "--tlsv1.2",
    "-w",
    "\n%{http_code} %{content_type}",
    "--max-filesize",
];

/// The most bytes of the line that `-w` in [`ARGS`] adds.
const LAST_LINE_BYTES: u64 = 256;

/// How long kumo waits for `curl` past the time limit it gives it.
const GRACE: Duration = Duration::from_secs(5);

/// A GET request and what it may take.
pub(crate) struct Request<'a> {
    pub(crate) url: &'a str,
    /// Options besides [`ARGS`] and those of the limits.
    pub(crate) options: &'a [&'a str],
    pub(crate) max_bytes: u64,
    pub(crate) max_time: Duration,
}

/// How a request ended.
#[derive(Debug)]
pub(crate) enum Fetched {
    Answer(Answer),
    /// `curl` failed. Its `stderr` may hold secrets of a proxy URL.
    Failed {
        stderr: Vec<u8>,
    },
    /// Stopped through [`Running`].
    Stopped,
    TimedOut,
    TooLarge,
}

/// An answer with any HTTP status.
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct Answer {
    /// Three digits; empty when `curl` wrote none.
    pub(crate) status: String,
    pub(crate) content_type: String,
    pub(crate) body: Vec<u8>,
}

/// Sends `request`. `Err` when `curl` could not be run.
pub(crate) fn get(env: &Env, running: &Running, request: &Request) -> io::Result<Fetched> {
    let mut cmd = Command::new("curl");
    cmd.args(ARGS)
        .arg(request.max_bytes.to_string())
        .arg("--max-time")
        .arg(request.max_time.as_secs().to_string())
        .args(request.options)
        .arg(request.url)
        .envs(env.curl_env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null());
    let limits = Limits {
        time: request.max_time + GRACE,
        stdout_bytes: request.max_bytes + LAST_LINE_BYTES,
    };
    Ok(match running.output_within(&mut cmd, limits)? {
        Limited::Ended(out) if !out.status.success() => Fetched::Failed { stderr: out.stderr },
        Limited::Ended(out) => {
            let answer = answer(out.stdout);
            if answer.body.len() as u64 > request.max_bytes {
                Fetched::TooLarge
            } else {
                Fetched::Answer(answer)
            }
        }
        Limited::Stopped => Fetched::Stopped,
        Limited::TimedOut => Fetched::TimedOut,
        Limited::TooMuchOutput => Fetched::TooLarge,
    })
}

/// Splits what `curl` wrote into the body and the line that `-w` in [`ARGS`] adds.
fn answer(mut stdout: Vec<u8>) -> Answer {
    let last_line = stdout
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|end| stdout.split_off(end))
        .unwrap_or_default();
    let last_line = String::from_utf8_lossy(&last_line);
    let last_line = last_line.trim_start_matches('\n');
    let (status, content_type) = last_line.split_once(' ').unwrap_or((last_line, ""));
    Answer {
        status: status.to_owned(),
        content_type: content_type.to_owned(),
        body: stdout,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_line_is_split_from_the_body() {
        let split = |stdout: &str| {
            let answer = answer(stdout.as_bytes().to_vec());
            let body = String::from_utf8(answer.body).unwrap();
            (answer.status, answer.content_type, body)
        };
        let parts =
            |status: &str, kind: &str, body: &str| (status.into(), kind.into(), body.into());
        assert_eq!(
            split("a\nb\n\n200 text/plain; charset=UTF-8"),
            parts("200", "text/plain; charset=UTF-8", "a\nb\n")
        );
        assert_eq!(split("\n401 "), parts("401", "", ""));
        assert_eq!(split("a\n200"), parts("200", "", "a"));
        assert_eq!(split("a"), parts("", "", "a"));
    }
}

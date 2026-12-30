//! Runs external commands that can be stopped from another thread.
//!
//! Each command runs in its own process group with a watchdog, so that [`Running::stop`], or kumo
//! exiting for any reason, ends it and every process it started.

use std::io::{self, Read};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// Most bytes of the standard error of a command run within [`Limits`] that are kept.
const MAX_STDERR_BYTES: u64 = 64 * 1024;

/// The watchdog of a command: the leader of the command's process group. It ignores SIGTERM and
/// the terminal's stop signals, then writes a line, after which the command may start. Once its
/// standard input, a pipe from kumo, reaches end of file, it sends SIGTERM to the group, which lets
/// git remove its lock files, then SIGCONT, so that a process the terminal stopped, as it stops a
/// background group that reads from it, can run its SIGTERM handler.
///
/// macOS does not send a group's signal to a process that is being forked at that moment, so the
/// watchdog sends both signals again after 0.1 seconds. The wait must be at least 0.03 seconds: a
/// second SIGTERM that follows sooner can end git before it has removed its files.
const WATCHDOG_SCRIPT: &str = "trap '' TERM TTIN TTOU; echo; read -r _; \
     kill 0; kill -CONT 0; /bin/sleep 0.1; kill 0; kill -CONT 0";

/// Stops the commands that run under it, from any thread. Clones share one state.
#[derive(Clone, Debug, Default)]
pub struct Running(Arc<Mutex<Watched>>);

#[derive(Debug, Default)]
struct Watched {
    stopped: bool,
    next_id: u64,
    /// kumo's end of the standard input of the watchdog of each command running now.
    pipes: Vec<(u64, ChildStdin)>,
}

impl Running {
    /// Sends SIGTERM to the commands running now and to every process they started. No later
    /// command starts. Returns at once, without waiting for them to end.
    pub fn stop(&self) {
        let mut watched = self.lock();
        watched.stopped = true;
        watched.pipes.clear();
    }

    /// Whether a command is running that has not been stopped.
    pub fn is_active(&self) -> bool {
        !self.lock().pipes.is_empty()
    }

    /// Runs `cmd` under a watchdog and collects its output. `None` when [`Running::stop`] kept it
    /// from starting, or was called and `cmd` did not succeed.
    pub(crate) fn output(&self, cmd: &mut Command) -> io::Result<Option<Output>> {
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let Some((child, watchdog)) = self.start(cmd)? else {
            return Ok(None);
        };
        let out = child.wait_with_output();
        watchdog.finish();
        let out = out?;
        Ok((out.status.success() || !self.is_stopped()).then_some(out))
    }

    /// [`Running::output`] of a command that may take at most `limits`. Past one of them, `cmd` is
    /// killed and the processes it started get SIGTERM. Only the first [`MAX_STDERR_BYTES`] of its
    /// standard error are kept.
    pub(crate) fn output_within(&self, cmd: &mut Command, limits: Limits) -> io::Result<Limited> {
        let deadline = Instant::now() + limits.time;
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let Some((mut child, watchdog)) = self.start(cmd)? else {
            return Ok(Limited::Stopped);
        };
        let stdout = read_in_background(child.stdout.take(), limits.stdout_bytes);
        let stderr = read_in_background(child.stderr.take(), MAX_STDERR_BYTES);
        let result = collect(&mut child, &stdout, &stderr, deadline);
        if matches!(result, Ok(Limited::Ended(_))) {
            watchdog.finish();
        } else {
            let _ = child.kill();
            let _ = child.wait();
            watchdog.end_group();
        }
        match result? {
            Limited::Ended(out) if !out.status.success() && self.is_stopped() => {
                Ok(Limited::Stopped)
            }
            limited => Ok(limited),
        }
    }

    /// Whether [`Running::stop`] has been called.
    pub(crate) fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    fn lock(&self) -> MutexGuard<'_, Watched> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts a watchdog, then `cmd` in the watchdog's process group. `None` once stopped.
    fn start(&self, cmd: &mut Command) -> io::Result<Option<(Child, Watchdog)>> {
        let mut watched = self.lock();
        if watched.stopped {
            return Ok(None);
        }
        let mut process = Command::new("/bin/sh")
            .args(["-c", WATCHDOG_SCRIPT])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pipe = process.stdin.take().expect("stdin is piped");
        let mut ready = process.stdout.take().expect("stdout is piped");
        // The watchdog keeps the group until it reads end of file, which needs `pipe` closed.
        let group = i32::try_from(process.id()).expect("process ids fit in an i32");
        let child = ready
            .read_exact(&mut [0])
            .and_then(|()| cmd.process_group(group).spawn());
        let child = match child {
            Ok(child) => child,
            Err(e) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(e);
            }
        };
        let id = watched.next_id;
        watched.next_id += 1;
        watched.pipes.push((id, pipe));
        let watchdog = Watchdog {
            running: self.clone(),
            id,
            process,
        };
        Ok(Some((child, watchdog)))
    }

    /// Removes the pipe of the watchdog `id`. `None` once [`Running::stop`] has closed it.
    fn take_pipe(&self, id: u64) -> Option<ChildStdin> {
        let mut watched = self.lock();
        let index = watched.pipes.iter().position(|(each, _)| *each == id)?;
        Some(watched.pipes.swap_remove(index).1)
    }
}

/// The watchdog of one command.
struct Watchdog {
    running: Running,
    id: u64,
    process: Child,
}

impl Watchdog {
    /// Ends the watchdog once its command has ended. Unless [`Running::stop`] has already closed
    /// its pipe, the watchdog is killed before the pipe closes, so processes the command left
    /// running, such as a credential cache, are left alone. After a stop, waits until the watchdog
    /// has sent its last signals.
    fn finish(mut self) {
        let pipe = self.running.take_pipe(self.id);
        if pipe.is_some() {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
        drop(pipe);
    }

    /// Has the watchdog send SIGTERM to the processes left in its group, then waits for it to end.
    fn end_group(mut self) {
        drop(self.running.take_pipe(self.id));
        let _ = self.process.wait();
    }
}

/// What a command may take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) time: Duration,
    /// The most bytes it may write to its standard output.
    pub(crate) stdout_bytes: u64,
}

/// How a command run within [`Limits`] ended.
#[derive(Debug)]
pub(crate) enum Limited {
    Ended(Output),
    /// As `None` from [`Running::output`].
    Stopped,
    TimedOut,
    TooMuchOutput,
}

/// How often to look whether a command that has closed its output has ended.
const EXIT_POLL: Duration = Duration::from_millis(5);

/// What was read of a stream: its first bytes, and whether there were more.
type Kept = io::Result<(Vec<u8>, bool)>;

/// Reads `stream` to its end on another thread, which sends its first `limit` bytes and whether
/// more followed as soon as both are known.
fn read_in_background(
    stream: Option<impl Read + Send + 'static>,
    limit: u64,
) -> mpsc::Receiver<Kept> {
    let mut stream = stream.expect("the output is piped");
    let (kept_tx, kept) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = (&mut stream).take(limit).read_to_end(&mut bytes);
        let more = read.and_then(|_| stream.read(&mut [0]));
        let _ = kept_tx.send(more.map(|more| (bytes, more > 0)));
        let _ = io::copy(&mut stream, &mut io::sink());
    });
    kept
}

/// Waits until `deadline` for the output of `child` and for its end.
fn collect(
    child: &mut Child,
    stdout: &mpsc::Receiver<Kept>,
    stderr: &mpsc::Receiver<Kept>,
    deadline: Instant,
) -> io::Result<Limited> {
    let wait_for = |kept: &mpsc::Receiver<Kept>| {
        let left = deadline.saturating_duration_since(Instant::now());
        kept.recv_timeout(left).ok().transpose()
    };
    let Some((stdout, more)) = wait_for(stdout)? else {
        return Ok(Limited::TimedOut);
    };
    if more {
        return Ok(Limited::TooMuchOutput);
    }
    let Some((stderr, _)) = wait_for(stderr)? else {
        return Ok(Limited::TimedOut);
    };
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Limited::Ended(Output {
                status,
                stdout,
                stderr,
            }));
        }
        if Instant::now() >= deadline {
            return Ok(Limited::TimedOut);
        }
        thread::sleep(EXIT_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", script]).stdin(Stdio::null());
        cmd
    }

    /// Whether process `pid` exists.
    fn alive(pid: &str) -> bool {
        Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn a_command_returns_its_output_and_is_no_longer_active() {
        let running = Running::default();
        let out = running
            .output(&mut sh("printf out; printf err >&2; exit 3"))
            .unwrap()
            .unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
        assert!(!running.is_active());

        let out = running.output(&mut sh("exit 0")).unwrap().unwrap();
        assert!(out.status.success());
        assert!(!running.is_active());
    }

    /// Waits up to 10 seconds for `done`, checking every 10 ms.
    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Runs `script` with [`Running::output`], stops it once `ready` holds, and returns what the
    /// command returned. Fails when that takes more than 10 seconds after the stop, or less than
    /// the time between the signals of the watchdog.
    fn stop_once(script: &str, ready: impl FnMut() -> bool) -> Option<Output> {
        stop_once_in(Running::output, script, ready)
    }

    /// [`stop_once`] of `script` run with `run`.
    fn stop_once_in<T: Send + 'static>(
        run: impl FnOnce(&Running, &mut Command) -> io::Result<T> + Send + 'static,
        script: &str,
        mut ready: impl FnMut() -> bool,
    ) -> T {
        let running = Running::default();
        let (result_tx, result) = std::sync::mpsc::channel();
        let command = {
            let running = running.clone();
            let mut cmd = sh(script);
            std::thread::spawn(move || {
                let _ = result_tx.send(run(&running, &mut cmd));
            })
        };
        wait_for("the command to start", || running.is_active() && ready());
        let stopped_at = Instant::now();
        running.stop();
        let out = result
            .recv_timeout(Duration::from_secs(10))
            .expect("the stopped command ended");
        assert!(stopped_at.elapsed() >= Duration::from_millis(100));
        command.join().unwrap();
        assert!(!running.is_active());
        out.unwrap()
    }

    #[test]
    fn stop_ends_a_command_and_what_it_started() {
        // `sleep` keeps the output open: the command ends only when `sleep` ends too.
        let dir = tempfile::tempdir().unwrap();
        let started = dir.path().join("started");
        let script = format!("sleep 30 & touch '{}'; wait", started.display());
        let result = stop_once(&script, || started.exists());
        assert!(result.is_none(), "{result:?}");
    }

    /// A script that creates `ready`, then starts a process once it gets SIGTERM. That process
    /// misses the SIGTERM, as one being forked at that moment does, and keeps the output open.
    fn starts_a_process_on_sigterm(ready: &std::path::Path) -> String {
        format!(
            "trap 'trap - TERM; sleep 30 & exit 1' TERM; sleep 30 & touch '{}'; wait",
            ready.display()
        )
    }

    #[test]
    fn stop_ends_a_process_that_missed_the_first_signal() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let script = starts_a_process_on_sigterm(&ready);
        let result = stop_once(&script, || ready.exists());
        assert!(result.is_none(), "{result:?}");
    }

    #[test]
    fn stop_within_limits_ends_a_process_that_missed_the_first_signal() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let script = starts_a_process_on_sigterm(&ready);
        let run = |running: &Running, cmd: &mut Command| running.output_within(cmd, LIMITS);
        let limited = stop_once_in(run, &script, || ready.exists());
        assert!(matches!(limited, Limited::Stopped), "{limited:?}");
    }

    #[test]
    fn stop_ends_a_command_the_terminal_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // SIGTTIN to the whole group, as the terminal sends when a process of a background group
        // reads from it. SIGTERM alone ends a stopped process that has no handler for it. The
        // process the handler starts ends only if the first SIGCONT comes before the second
        // SIGTERM.
        let script = format!(
            "trap 'trap - TERM; sleep 30 & exit 1' TERM; echo $$ > '{}'; kill -TTIN 0; sleep 30",
            pid_file.display()
        );
        let stopped = || {
            let Ok(pid) = std::fs::read_to_string(&pid_file) else {
                return false;
            };
            let state = Command::new("/bin/ps")
                .args(["-o", "stat=", "-p", pid.trim()])
                .output()
                .unwrap();
            state.stdout.starts_with(b"T")
        };
        let result = stop_once(&script, stopped);
        assert!(result.is_none(), "{result:?}");
    }

    #[test]
    fn stop_ends_a_command_stopped_after_the_first_signals() {
        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let script = format!(
            "trap 'kill -TTIN $$; exit 1' TERM; sleep 30 & touch '{}'; wait",
            ready.display()
        );
        let result = stop_once(&script, || ready.exists());
        assert!(result.is_none(), "{result:?}");
    }

    #[test]
    fn after_stop_no_command_starts() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("ran");
        let running = Running::default();
        running.stop();
        let script = format!("touch '{}'", marker.display());
        assert!(running.output(&mut sh(&script)).unwrap().is_none());
        assert!(!marker.exists());
    }

    #[test]
    fn a_stopped_command_that_succeeds_keeps_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let trapped = dir.path().join("trapped");
        let script = format!(
            "trap '' TERM; touch '{}'; sleep 0.3; printf done",
            trapped.display()
        );
        let out = stop_once(&script, || trapped.exists()).unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"done");
    }

    #[test]
    fn a_finished_command_leaves_what_it_started_running() {
        let running = Running::default();
        let script = "sleep 30 >/dev/null 2>&1 & echo $!";
        let out = running.output(&mut sh(script)).unwrap().unwrap();
        let pid = String::from_utf8(out.stdout).unwrap();
        let pid = pid.trim();
        let left = alive(pid);
        let _ = Command::new("/bin/kill").arg(pid).status();
        assert!(left);
    }

    const LIMITS: Limits = Limits {
        time: Duration::from_secs(10),
        stdout_bytes: 8,
    };

    #[test]
    fn a_command_within_its_limits_returns_its_output() {
        let running = Running::default();
        let script = "printf 12345678; printf err >&2; exit 3";
        match running.output_within(&mut sh(script), LIMITS).unwrap() {
            Limited::Ended(out) => {
                assert_eq!(out.status.code(), Some(3));
                assert_eq!(out.stdout, b"12345678");
                assert_eq!(out.stderr, b"err");
            }
            other => panic!("{other:?}"),
        }
        assert!(!running.is_active());
    }

    #[test]
    fn a_long_error_output_is_read_to_its_end_and_cut() {
        let script = "head -c 1000000 /dev/zero >&2; printf done";
        match Running::default()
            .output_within(&mut sh(script), LIMITS)
            .unwrap()
        {
            Limited::Ended(out) => {
                assert!(out.status.success());
                assert_eq!(out.stdout, b"done");
                assert_eq!(out.stderr.len() as u64, MAX_STDERR_BYTES);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Runs `script`, which writes the id of a process it leaves running to `pid_file`, with at
    /// most `time`, and checks that the process has ended soon after.
    fn limited(script: &str, pid_file: &std::path::Path, time: Duration) -> Limited {
        let _ = std::fs::remove_file(pid_file);
        let running = Running::default();
        let limits = Limits { time, ..LIMITS };
        let started = Instant::now();
        let limited = running.output_within(&mut sh(script), limits).unwrap();
        assert!(started.elapsed() < Duration::from_secs(8));
        assert!(!running.is_active());
        let pid = std::fs::read_to_string(pid_file).unwrap();
        assert_ne!(pid.trim(), "");
        wait_for("the process it started to end", || !alive(pid.trim()));
        limited
    }

    #[test]
    fn a_command_past_a_limit_is_killed_with_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let pid = dir.path().join("pid");
        let short = Duration::from_secs(2);
        let sleeping = format!("sleep 30 & echo $! > '{}'", pid.display());

        assert!(matches!(
            limited(&format!("{sleeping}; wait"), &pid, short),
            Limited::TimedOut
        ));
        let closes_output = format!("{sleeping}; exec >/dev/null 2>&1; wait");
        let closes_output = closes_output.replace("sleep 30", "sleep 30 >/dev/null 2>&1");
        assert!(matches!(
            limited(&closes_output, &pid, short),
            Limited::TimedOut
        ));
        let endless = format!("{sleeping}; while :; do echo more; done");
        assert!(matches!(
            limited(&endless, &pid, Duration::from_secs(10)),
            Limited::TooMuchOutput
        ));
    }

    #[test]
    fn a_command_that_ignores_sigterm_is_killed_at_the_time_limit() {
        let script = "trap '' TERM; while :; do :; done";
        let limits = Limits {
            time: Duration::from_millis(300),
            ..LIMITS
        };
        let started = Instant::now();
        let limited = Running::default()
            .output_within(&mut sh(script), limits)
            .unwrap();
        assert!(matches!(limited, Limited::TimedOut), "{limited:?}");
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn a_stopped_command_within_limits_is_stopped() {
        let running = Running::default();
        let stopping = {
            let running = running.clone();
            thread::spawn(move || {
                wait_for("the command to start", || running.is_active());
                running.stop();
            })
        };
        let limited = running.output_within(&mut sh("sleep 30"), LIMITS).unwrap();
        stopping.join().unwrap();
        assert!(matches!(limited, Limited::Stopped), "{limited:?}");
        let limited = running.output_within(&mut sh("exit 0"), LIMITS).unwrap();
        assert!(matches!(limited, Limited::Stopped), "{limited:?}");
    }
}

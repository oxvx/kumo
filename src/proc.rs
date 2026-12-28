//! Runs external commands that can be stopped from another thread.
//!
//! Each command runs in its own process group with a watchdog, so that [`Running::stop`], or kumo
//! exiting for any reason, ends it and every process it started.

use std::io::{self, Read as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// The watchdog of a command: the leader of the command's process group. It ignores SIGTERM and
/// the terminal's stop signals, then writes a line, after which the command may start. Once its
/// standard input, a pipe from kumo, reaches end of file, it sends SIGTERM to the group, which lets
/// git remove its lock files, then SIGCONT, so that a process the terminal stopped, as it stops a
/// background group that reads from it, receives the SIGTERM.
const WATCHDOG_SCRIPT: &str = "trap '' TERM TTIN TTOU; echo; read -r _; kill 0; kill -CONT 0";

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

    fn is_stopped(&self) -> bool {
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
    /// running, such as a credential cache, are left alone.
    fn finish(mut self) {
        let pipe = self.running.take_pipe(self.id);
        if pipe.is_some() {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
        drop(pipe);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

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

    /// Runs `script`, stops it once `ready` holds, and returns what the command returned. Fails
    /// when the command has not ended 10 seconds after the stop.
    fn stop_once(script: &str, mut ready: impl FnMut() -> bool) -> Option<Output> {
        let running = Running::default();
        let (result_tx, result) = std::sync::mpsc::channel();
        let command = {
            let running = running.clone();
            let mut cmd = sh(script);
            std::thread::spawn(move || {
                let _ = result_tx.send(running.output(&mut cmd));
            })
        };
        wait_for("the command to start", || running.is_active() && ready());
        running.stop();
        let out = result
            .recv_timeout(Duration::from_secs(10))
            .expect("the stopped command ended");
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

    #[test]
    fn stop_ends_a_command_the_terminal_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        // SIGTTIN to the whole group, as the terminal sends when a process of a background group
        // reads from it.
        let script = format!("echo $$ > '{}'; kill -TTIN 0; sleep 30", pid_file.display());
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
}

//! Restoring the terminal when kumo quits, fails or panics.

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use ratatui::crossterm::event::DisableBracketedPaste;
use ratatui::crossterm::{execute, terminal};

use crate::error::printable;

pub(super) struct RestoreTerminal;

impl Drop for RestoreTerminal {
    fn drop(&mut self) {
        restore();
    }
}

/// Sets a panic hook that restores the terminal before a panic on this thread, the drawing thread,
/// is reported. The report of a panic on another thread is sent to the returned receiver, and the
/// terminal is left as it is.
pub(super) fn set_panic_hook() -> Receiver<String> {
    let drawing = thread::current().id();
    let (reports, worker_reports) = mpsc::channel();
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if thread::current().id() == drawing {
            restore();
            previous_hook(info);
        } else {
            let _ = reports.send(printable(&info.to_string()));
        }
    }));
    worker_reports
}

/// Fails with the first of `reports`, when there is one.
pub(super) fn check_panics(reports: &Receiver<String>) -> io::Result<()> {
    match reports.try_recv() {
        Ok(report) => Err(io::Error::other(format!(
            "stopped after an internal error: {report}"
        ))),
        Err(_) => Ok(()),
    }
}

/// Turns raw mode and bracketed paste off, whether or not they were on.
fn restore() {
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    let _ = terminal::disable_raw_mode();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reported_panic_is_an_error_with_the_report() {
        let (reports, received) = mpsc::channel();
        assert!(check_panics(&received).is_ok());
        reports.send("panicked at a.rs:1:2".to_owned()).unwrap();
        assert_eq!(
            check_panics(&received).unwrap_err().to_string(),
            "stopped after an internal error: panicked at a.rs:1:2"
        );
    }
}

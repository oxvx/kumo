//! Sending what is drawn in one pass at once.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsFd;

use ratatui::crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};
use ratatui::crossterm::{execute, queue};

/// Keeps what is written to `&Output` until [`Output::send`]; flushing does nothing.
pub(super) struct Output<W> {
    inner: RefCell<W>,
    kept: RefCell<Vec<u8>>,
}

impl Output<File> {
    /// Sends to standard output, without the buffer of [`io::Stdout`], which would write an update
    /// with line ends in two parts. Flush what is written to [`io::stdout`] before the next send.
    pub(super) fn stdout() -> io::Result<Self> {
        let stdout = io::stdout().as_fd().try_clone_to_owned()?;
        Ok(Self::new(stdout.into()))
    }
}

impl<W: Write> Output<W> {
    pub(super) fn new(inner: W) -> Self {
        Self {
            inner: RefCell::new(inner),
            kept: RefCell::default(),
        }
    }

    /// Writes what was kept, if anything, as one synchronized update, which a terminal that
    /// supports it shows at once. Some terminals answer nothing during an update, so nothing kept
    /// may ask the terminal for an answer.
    pub(super) fn send(&self) -> io::Result<()> {
        let kept = self.kept.take();
        if kept.is_empty() {
            return Ok(());
        }
        let mut update = Vec::with_capacity(kept.len() + 16);
        queue!(update, BeginSynchronizedUpdate)?;
        update.extend(kept);
        queue!(update, EndSynchronizedUpdate)?;
        let mut inner = self.inner.borrow_mut();
        let sent = inner.write_all(&update).and_then(|()| inner.flush());
        if sent.is_err() {
            let _ = execute!(inner, EndSynchronizedUpdate);
        }
        sent
    }

    #[cfg(test)]
    pub(super) fn into_inner(self) -> W {
        self.inner.into_inner()
    }
}

impl<W> Write for &Output<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.kept.borrow_mut().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_is_sent_as_one_update() {
        let output = Output::new(Vec::new());
        output.send().unwrap();
        write!(&output, "a").unwrap();
        (&output).flush().unwrap();
        write!(&output, "b").unwrap();
        assert!(output.inner.borrow().is_empty());
        output.send().unwrap();
        output.send().unwrap();
        assert_eq!(*output.inner.borrow(), b"\x1b[?2026hab\x1b[?2026l");
    }

    /// Takes 9 bytes of the first write, fails the second, then takes everything.
    #[derive(Default)]
    struct FailsOnce {
        written: Vec<u8>,
        writes: u32,
    }

    impl Write for FailsOnce {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            match self.writes {
                1 => self.written.write(&bytes[..9]),
                2 => Err(io::Error::other("failed")),
                _ => self.written.write(bytes),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn an_update_that_could_not_be_written_whole_is_ended() {
        let output = Output::new(FailsOnce::default());
        write!(&output, "abc").unwrap();
        assert!(output.send().is_err());
        assert_eq!(output.inner.borrow().written, b"\x1b[?2026ha\x1b[?2026l");
    }
}

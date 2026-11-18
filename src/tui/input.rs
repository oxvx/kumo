//! Single-line text fields: one for plain text and one for a passphrase.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::SecretString;

/// Longest text a [`TextInput`] accepts, in characters.
const MAX_TEXT_CHARS: usize = 1024;

/// Bytes a [`SecretInput`] reserves. Input that does not fit is refused.
const SECRET_BYTES: usize = 256;

/// What a key did to a field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Edit {
    Changed,
    Submit,
    Ignored,
}

/// A line of text and a cursor, counted in characters.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct TextInput {
    text: String,
    cursor: usize,
}

impl TextInput {
    /// A field holding `text` with the cursor at its end.
    pub(crate) fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            cursor: text.chars().count(),
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// The text before the cursor and the text after it.
    pub(crate) fn split_at_cursor(&self) -> (&str, &str) {
        self.text.split_at(self.byte_index(self.cursor))
    }

    pub(crate) fn handle(&mut self, key: KeyEvent) -> Edit {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Enter => return Edit::Submit,
            KeyCode::Char('u') if ctrl => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !ctrl && !c.is_control() && len < MAX_TEXT_CHARS => {
                let at = self.byte_index(self.cursor);
                self.text.insert(at, c);
                self.cursor += 1;
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_index(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte_index(self.cursor);
                self.text.remove(at);
            }
            KeyCode::Left if self.cursor > 0 => self.cursor -= 1,
            KeyCode::Right if self.cursor < len => self.cursor += 1,
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            _ => return Edit::Ignored,
        }
        Edit::Changed
    }

    /// The byte offset of character `chars`, or the end of the text.
    fn byte_index(&self, chars: usize) -> usize {
        self.text
            .char_indices()
            .nth(chars)
            .map_or(self.text.len(), |(at, _)| at)
    }
}

/// A passphrase being typed. Only characters are appended or removed at the end; the text is
/// wiped when cleared or dropped. A character that would not fit in the capacity reserved at the
/// start is refused, so the text is never moved to a new allocation.
#[derive(Debug)]
pub(crate) struct SecretInput {
    text: Zeroizing<String>,
}

impl Default for SecretInput {
    fn default() -> Self {
        Self {
            text: Zeroizing::new(String::with_capacity(SECRET_BYTES)),
        }
    }
}

impl SecretInput {
    /// Characters typed, for drawing one mask character each.
    pub(crate) fn chars(&self) -> usize {
        self.text.chars().count()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Whether both fields hold the same text.
    pub(crate) fn matches(&self, other: &Self) -> bool {
        *self.text == *other.text
    }

    pub(crate) fn clear(&mut self) {
        self.text.zeroize();
    }

    /// The passphrase as a secret, leaving the field empty.
    pub(crate) fn take(&mut self) -> SecretString {
        let secret = SecretString::from(self.text.as_str());
        self.clear();
        secret
    }

    pub(crate) fn handle(&mut self, key: KeyEvent) -> Edit {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => return Edit::Submit,
            KeyCode::Char('u') if ctrl => self.clear(),
            KeyCode::Char(c)
                if !ctrl
                    && !c.is_control()
                    && self.text.len() + c.len_utf8() <= self.text.capacity() =>
            {
                self.text.push(c);
            }
            KeyCode::Backspace if !self.text.is_empty() => {
                self.text.pop();
            }
            _ => return Edit::Ignored,
        }
        Edit::Changed
    }
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret;

    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typed(input: &mut TextInput, text: &str) {
        for c in text.chars() {
            assert_eq!(input.handle(key(KeyCode::Char(c))), Edit::Changed);
        }
    }

    #[test]
    fn edits_at_the_cursor_in_characters() {
        let mut input = TextInput::new("가나");
        input.handle(key(KeyCode::Left));
        typed(&mut input, "x");
        assert_eq!(input.text(), "가x나");
        assert_eq!(input.split_at_cursor(), ("가x", "나"));
        input.handle(key(KeyCode::Backspace));
        input.handle(key(KeyCode::Delete));
        assert_eq!(input.text(), "가");
        input.handle(key(KeyCode::Home));
        typed(&mut input, "~");
        input.handle(key(KeyCode::End));
        typed(&mut input, "/");
        assert_eq!(input.text(), "~가/");
        let ctrl_u = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        input.handle(ctrl_u);
        assert_eq!(input.text(), "");
    }

    #[test]
    fn refuses_control_characters_and_reports_enter() {
        let mut input = TextInput::default();
        assert_eq!(input.handle(key(KeyCode::Char('\u{1b}'))), Edit::Ignored);
        assert_eq!(input.handle(key(KeyCode::Tab)), Edit::Ignored);
        assert_eq!(input.handle(key(KeyCode::Enter)), Edit::Submit);
        assert_eq!(input.text(), "");
    }

    #[test]
    fn the_secret_buffer_never_grows() {
        let mut input = SecretInput::default();
        let capacity = input.text.capacity();
        let mut accepted = 0;
        for _ in 0..capacity + 10 {
            if input.handle(key(KeyCode::Char('x'))) == Edit::Changed {
                accepted += 1;
            }
        }
        assert_eq!(accepted, capacity);
        assert_eq!(input.text.capacity(), capacity);
        assert_eq!(input.chars(), capacity);
    }

    #[test]
    fn take_returns_the_secret_and_empties_the_field() {
        let mut input = SecretInput::default();
        for c in "pa ss".chars() {
            input.handle(key(KeyCode::Char(c)));
        }
        input.handle(key(KeyCode::Backspace));
        let mut other = SecretInput::default();
        for c in "pa s".chars() {
            other.handle(key(KeyCode::Char(c)));
        }
        assert!(input.matches(&other));
        assert_eq!(input.take().expose_secret(), "pa s");
        assert!(input.is_empty());
    }
}

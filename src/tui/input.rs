//! Single-line text fields: one for plain text and one for a passphrase.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use zeroize::{Zeroize, Zeroizing};

use crate::crypto::SecretString;

/// Longest text a [`TextInput`] accepts, in characters.
pub(crate) const MAX_TEXT_CHARS: usize = 1024;

/// Bytes a [`SecretInput`] reserves. Input that does not fit is refused.
pub(crate) const SECRET_BYTES: usize = 256;

/// What a key did to a field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Edit {
    Changed,
    Submit,
    Ignored,
}

/// What a paste did to a field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pasted {
    /// Every accepted character of the paste is in the field.
    Whole,
    /// The field reached its limit before the end of the paste; the rest is left out.
    Cut,
}

/// Whether a field takes `c`, typed or pasted.
fn accepts(c: char) -> bool {
    !c.is_control()
}

/// Whether `key` is a character or Enter pressed with Ctrl or Option. Esc and Enter, or Esc and a
/// character other than `[` and `O`, are also that key with Option when they are read together.
pub(crate) fn is_modified_char_or_enter(key: KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_) | KeyCode::Enter)
        && key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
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

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The text before the cursor and the text after it.
    pub(crate) fn split_at_cursor(&self) -> (&str, &str) {
        self.text.split_at(self.byte_index(self.cursor))
    }

    pub(crate) fn handle(&mut self, key: KeyEvent) -> Edit {
        let len = self.text.chars().count();
        match key.code {
            KeyCode::Enter if !is_modified_char_or_enter(key) => return Edit::Submit,
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.text.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c)
                if !is_modified_char_or_enter(key) && accepts(c) && self.room() > 0 =>
            {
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

    /// Inserts `text` at the cursor without its control characters, line breaks included, up to
    /// [`MAX_TEXT_CHARS`] in all.
    pub(crate) fn paste(&mut self, text: &str) -> Pasted {
        let mut accepted = text.chars().filter(|&c| accepts(c));
        let pasted: String = accepted.by_ref().take(self.room()).collect();
        let at = self.byte_index(self.cursor);
        self.text.insert_str(at, &pasted);
        self.cursor += pasted.chars().count();
        if accepted.next().is_some() {
            Pasted::Cut
        } else {
            Pasted::Whole
        }
    }

    /// How many more characters the field takes.
    fn room(&self) -> usize {
        MAX_TEXT_CHARS.saturating_sub(self.text.chars().count())
    }

    /// The byte offset of character `chars`, or the end of the text.
    fn byte_index(&self, chars: usize) -> usize {
        self.text
            .char_indices()
            .nth(chars)
            .map_or(self.text.len(), |(at, _)| at)
    }
}

/// A passphrase being typed. Characters are only appended or removed at the end; the text is
/// wiped when cleared or dropped. A character that would not fit in the capacity reserved at the
/// start is refused, so the text is never moved to a new allocation.
pub(crate) struct SecretInput {
    text: Zeroizing<String>,
}

/// Shows the number of characters, never the text.
impl std::fmt::Debug for SecretInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretInput")
            .field("chars", &self.chars())
            .finish()
    }
}

impl Default for SecretInput {
    fn default() -> Self {
        Self {
            text: Zeroizing::new(String::with_capacity(SECRET_BYTES)),
        }
    }
}

impl SecretInput {
    /// Characters typed, as Unicode scalar values.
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
        match key.code {
            KeyCode::Enter if !is_modified_char_or_enter(key) => return Edit::Submit,
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.clear(),
            KeyCode::Char(c) if !is_modified_char_or_enter(key) && accepts(c) && self.fits(c) => {
                self.text.push(c);
            }
            KeyCode::Backspace if !self.text.is_empty() => {
                self.text.pop();
            }
            _ => return Edit::Ignored,
        }
        Edit::Changed
    }

    /// Appends `text` without its control characters, line breaks included, one character at a
    /// time until a character does not fit.
    pub(crate) fn paste(&mut self, text: &str) -> Pasted {
        for c in text.chars().filter(|&c| accepts(c)) {
            if !self.fits(c) {
                return Pasted::Cut;
            }
            self.text.push(c);
        }
        Pasted::Whole
    }

    /// Whether `c` fits in the capacity reserved at the start.
    fn fits(&self, c: char) -> bool {
        self.text.len() + c.len_utf8() <= self.text.capacity()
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
    fn letters_and_enter_with_option_or_ctrl_are_ignored() {
        let mut text = TextInput::new("a");
        let mut secret = SecretInput::default();
        secret.paste("a");
        for modifiers in [KeyModifiers::ALT, KeyModifiers::CONTROL] {
            for code in [KeyCode::Char('b'), KeyCode::Enter] {
                let pressed = KeyEvent::new(code, modifiers);
                assert_eq!(text.handle(pressed), Edit::Ignored, "{pressed:?}");
                assert_eq!(secret.handle(pressed), Edit::Ignored, "{pressed:?}");
            }
        }
        for typed in [
            KeyEvent::new(KeyCode::Char('å'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT),
        ] {
            assert_eq!(text.handle(typed), Edit::Changed);
            assert_eq!(secret.handle(typed), Edit::Changed);
        }
        assert_eq!(text.text(), "aåA");
        assert_eq!(*secret.text, "aåA");
    }

    #[test]
    fn a_paste_is_inserted_at_the_cursor_in_characters() {
        let mut input = TextInput::new("가나");
        input.handle(key(KeyCode::Left));
        assert_eq!(input.paste("다x"), Pasted::Whole);
        assert_eq!(input.split_at_cursor(), ("가다x", "나"));
        input.handle(key(KeyCode::Home));
        assert_eq!(input.paste("~/"), Pasted::Whole);
        assert_eq!(input.split_at_cursor(), ("~/", "가다x나"));
    }

    #[test]
    fn a_paste_drops_control_characters_and_line_breaks() {
        let mut input = TextInput::default();
        assert_eq!(input.paste("/tmp/\tre\u{1b}mote\r\n.git\n"), Pasted::Whole);
        assert_eq!(input.split_at_cursor(), ("/tmp/remote.git", ""));
        assert_eq!(input.paste("\r\n\u{7f}"), Pasted::Whole);
        assert_eq!(input.paste(""), Pasted::Whole);
        assert_eq!(input.text(), "/tmp/remote.git");
    }

    #[test]
    fn a_paste_is_cut_at_the_longest_text() {
        let mut input = TextInput::new(&"a".repeat(MAX_TEXT_CHARS - 2));
        input.handle(key(KeyCode::Home));
        assert_eq!(input.paste("가나\n"), Pasted::Whole);
        assert_eq!(input.split_at_cursor().0, "가나");
        input.handle(key(KeyCode::Backspace));
        assert_eq!(input.paste("다라"), Pasted::Cut);
        assert_eq!(input.text().chars().count(), MAX_TEXT_CHARS);
        assert_eq!(input.split_at_cursor().0, "가다");
        assert_eq!(input.paste("x"), Pasted::Cut);
        assert_eq!(input.paste("\r\n"), Pasted::Whole);
        assert_eq!(input.handle(key(KeyCode::Char('x'))), Edit::Ignored);
    }

    #[test]
    fn a_pasted_secret_drops_control_characters_and_is_cut_at_the_buffer() {
        let mut input = SecretInput::default();
        let capacity = input.text.capacity();
        assert_eq!(input.paste("pa\tss\r\n"), Pasted::Whole);
        assert_eq!(*input.text, "pass");
        let long = "가".repeat(capacity);
        assert_eq!(input.paste(&long), Pasted::Cut);
        assert_eq!(input.text.capacity(), capacity);
        assert_eq!(input.text.len(), 4 + (capacity - 4) / 3 * 3);
        assert_eq!(input.paste("가"), Pasted::Cut);
        assert_eq!(input.paste("\n"), Pasted::Whole);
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

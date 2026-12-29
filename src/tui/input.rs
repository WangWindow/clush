//! Single-line text input used by TUI forms.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Default)]
pub struct TextInput {
    chars: Vec<char>,
    cursor: usize,
}

impl TextInput {
    pub fn new(value: &str) -> Self {
        let chars: Vec<char> = value.chars().collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn set(&mut self, value: &str) {
        self.chars = value.chars().collect();
        self.cursor = self.chars.len();
    }

    /// Insert pasted or typed text, stripping newlines and control characters.
    pub fn insert_str(&mut self, text: &str) {
        let filtered: Vec<char> = text.chars().filter(|c| !c.is_control()).collect();
        if filtered.is_empty() {
            return;
        }
        self.chars
            .splice(self.cursor..self.cursor, filtered.iter().copied());
        self.cursor += filtered.len();
    }

    fn insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        self.chars.insert(self.cursor, ch);
        self.cursor += 1;
    }

    /// Handle editing keys. Returns true when the key was consumed.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                self.chars.clear();
                self.cursor = 0;
                true
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                true
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.chars.len();
                true
            }
            KeyCode::Char('w') if ctrl => {
                // Delete the word before the cursor.
                let mut i = self.cursor;
                while i > 0 && self.chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !self.chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                self.chars.drain(i..self.cursor);
                self.cursor = i;
                true
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.insert_char(c);
                true
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
                true
            }
            KeyCode::Left => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                }
                true
            }
            KeyCode::Right => {
                if self.cursor < self.chars.len() {
                    self.cursor += 1;
                }
                true
            }
            KeyCode::Home => {
                self.cursor = 0;
                true
            }
            KeyCode::End => {
                self.cursor = self.chars.len();
                true
            }
            _ => false,
        }
    }

    /// Fit terminal columns, returning the cursor's character index in the
    /// visible text and whether the left side was clipped.
    pub fn window(&self, columns: usize, focused: bool) -> (String, usize, bool) {
        let width = |ch: char| ch.width().unwrap_or(0);
        let mut start = 0;
        if focused {
            let cursor_width = self.chars.get(self.cursor).copied().map(width).unwrap_or(1);
            let mut remaining = columns.saturating_sub(cursor_width.max(1));
            start = self.cursor;
            while start > 0 {
                let w = width(self.chars[start - 1]);
                if w > remaining {
                    break;
                }
                start -= 1;
                remaining -= w;
            }
        }
        let mut end = start;
        let mut remaining = columns;
        while let Some(&ch) = self.chars.get(end) {
            let w = width(ch);
            if w > remaining {
                break;
            }
            end += 1;
            remaining -= w;
        }
        let text = self.chars[start..end].iter().collect();
        (text, self.cursor.min(end) - start, start > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn editing_operations() {
        let mut input = TextInput::new("hello");
        input.handle_key(key(KeyCode::Left));
        input.handle_key(key(KeyCode::Backspace));
        assert_eq!(input.value(), "helo");
        input.handle_key(key(KeyCode::End));
        input.insert_str(" world");
        assert_eq!(input.value(), "helo world");
        input.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(input.value(), "");
        input.insert_str("a\nb\tc");
        assert_eq!(input.value(), "abc");
    }

    #[test]
    fn window_accounts_for_wide_characters_and_cursor_cell() {
        let mut input = TextInput::new("ab中文");
        assert_eq!(input.window(5, true), ("中文".into(), 2, true));
        input.handle_key(key(KeyCode::Left));
        assert_eq!(input.window(5, true), ("b中文".into(), 2, true));
        assert_eq!(input.window(5, false), ("ab中".into(), 3, false));
        assert_eq!(
            TextInput::new("12345").window(5, true),
            ("2345".into(), 4, true)
        );
    }

    #[test]
    fn window_follows_cursor() {
        let mut input = TextInput::new("0123456789");
        let (text, cursor, skipped) = input.window(5, true);
        // Four characters plus the cursor cell fit in five columns.
        assert_eq!(text, "6789");
        assert_eq!(cursor, 4);
        assert!(skipped);
        input.handle_key(key(KeyCode::Home));
        let (text, cursor, skipped) = input.window(5, true);
        assert_eq!(text, "01234");
        assert_eq!(cursor, 0);
        assert!(!skipped);
        let (text, _, _) = input.window(5, false);
        assert_eq!(text, "01234");
    }
}

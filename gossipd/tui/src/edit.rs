//! A small text field: what you are writing, and where the cursor is.

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Default, Debug, PartialEq)]
pub struct Edit {
    pub text: String,
    /// Byte offset, always between two characters as people see them.
    pub at: usize,
}

impl Edit {
    pub fn new(text: &str) -> Self {
        Edit { text: text.into(), at: text.len() }
    }

    pub fn take(&mut self) -> String {
        self.at = 0;
        std::mem::take(&mut self.text)
    }

    pub fn insert(&mut self, s: &str) {
        self.text.insert_str(self.at, s);
        self.at += s.len();
    }

    fn before(&self) -> usize {
        self.text[..self.at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        self.text[self.at..].graphemes(true).next().map_or(self.at, |g| self.at + g.len())
    }

    fn word_before(&self) -> usize {
        let words = self.text[..self.at].split_word_bound_indices();
        words.rev().find(|(_, w)| !w.trim().is_empty()).map_or(0, |(i, _)| i)
    }

    fn word_after(&self) -> usize {
        let mut words = self.text[self.at..].split_word_bound_indices();
        words.find(|(_, w)| !w.trim().is_empty()).map_or(self.text.len(), |(i, w)| self.at + i + w.len())
    }

    fn line_start(&self) -> usize {
        self.text[..self.at].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.at..].find('\n').map_or(self.text.len(), |i| self.at + i)
    }

    fn cut(&mut self, from: usize, to: usize) {
        self.text.replace_range(from..to, "");
        self.at = from;
    }

    /// Move a line up or down; false at the first or last line.
    pub fn vertical(&mut self, down: bool) -> bool {
        let column = self.text[self.line_start()..self.at].graphemes(true).count();
        let start = if down {
            match self.line_end() {
                end if end == self.text.len() => return false,
                end => end + 1,
            }
        } else {
            match self.line_start() {
                0 => return false,
                start => self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1),
            }
        };
        let line = self.text[start..].split('\n').next().unwrap_or("");
        self.at = start + line.grapheme_indices(true).nth(column).map_or(line.len(), |(i, _)| i);
        true
    }

    /// Handle a key that edits or moves. False if it is not one of those.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            // AltGr arrives as Ctrl+Alt with the character it typed.
            KeyCode::Char(c) if ctrl == alt => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace if ctrl || alt => self.cut(self.word_before(), self.at),
            KeyCode::Char('w') if ctrl => self.cut(self.word_before(), self.at),
            KeyCode::Backspace | KeyCode::Char('h') if ctrl || k.code == KeyCode::Backspace => self.cut(self.before(), self.at),
            KeyCode::Delete if ctrl || alt => self.cut(self.at, self.word_after()),
            KeyCode::Char('d') if alt => self.cut(self.at, self.word_after()),
            KeyCode::Delete => self.cut(self.at, self.after()),
            KeyCode::Char('u') if ctrl => self.cut(self.line_start(), self.at),
            KeyCode::Left if ctrl || alt => self.at = self.word_before(),
            KeyCode::Char('b') if alt => self.at = self.word_before(),
            KeyCode::Right if ctrl || alt => self.at = self.word_after(),
            KeyCode::Char('f') if alt => self.at = self.word_after(),
            KeyCode::Left => self.at = self.before(),
            KeyCode::Right => self.at = self.after(),
            KeyCode::Home => self.at = self.line_start(),
            KeyCode::Char('a') if ctrl => self.at = self.line_start(),
            KeyCode::End => self.at = self.line_end(),
            KeyCode::Char('e') if ctrl => self.at = self.line_end(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(e: &mut Edit, codes: &[(KeyCode, KeyModifiers)]) {
        for (c, m) in codes {
            e.key(KeyEvent::new(*c, *m));
        }
    }
    const NO: KeyModifiers = KeyModifiers::NONE;
    const CTRL: KeyModifiers = KeyModifiers::CONTROL;

    #[test]
    fn edits_whole_characters_and_words() {
        let mut e = Edit::new("héllo 👩‍👩‍👧 big world");
        keys(&mut e, &[(KeyCode::Char('w'), CTRL), (KeyCode::Backspace, CTRL)]);
        assert_eq!(e.text, "héllo 👩‍👩‍👧 ");
        keys(&mut e, &[(KeyCode::Backspace, NO), (KeyCode::Backspace, NO)]);
        assert_eq!(e.text, "héllo ");
        keys(&mut e, &[(KeyCode::Home, NO), (KeyCode::Right, NO), (KeyCode::Right, NO), (KeyCode::Char('x'), NO), (KeyCode::Delete, NO)]);
        assert_eq!((e.text.as_str(), e.at), ("héxlo ", 4));
        keys(&mut e, &[(KeyCode::Left, CTRL), (KeyCode::Right, CTRL), (KeyCode::Char('u'), CTRL)]);
        assert_eq!(e, Edit { text: " ".into(), at: 0 });
        // Nothing left to act on.
        keys(&mut e, &[(KeyCode::Backspace, NO), (KeyCode::Left, NO), (KeyCode::Left, CTRL), (KeyCode::End, NO), (KeyCode::Right, NO), (KeyCode::Delete, NO), (KeyCode::Delete, CTRL)]);
        assert_eq!(e.text, " ");
    }

    #[test]
    fn moves_between_lines_and_stops_at_the_edges() {
        let mut e = Edit::new("long line\nab\nthird");
        assert!(e.vertical(false) && e.at == 12, "{}", e.at);
        assert!(e.vertical(false) && e.at == 2);
        assert!(!e.vertical(false));
        assert!(e.vertical(true) && e.vertical(true) && !e.vertical(true));
        assert_eq!(e.at, 15);
    }

    #[test]
    fn letters_typed_with_altgr_are_text_and_shortcuts_are_not() {
        let mut e = Edit::default();
        assert!(e.key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT)));
        assert!(!e.key(KeyEvent::new(KeyCode::Char('k'), CTRL)));
        assert!(!e.key(KeyEvent::new(KeyCode::Enter, NO)));
        assert_eq!(e.text, "@");
    }
}

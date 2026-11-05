//! The editing rules of a one-line text field (the part of `QQC2.TextField` / `QQuickTextInput` the settings pages use): a cursor and an
//! optional selection over a `String`, in characters. No clipboard (not translated), no undo.

use super::input::{Key, Mods};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextEdit {
    /// cursor position in characters
    pub cursor: usize,
    /// the other end of the selection (equal to `cursor` when nothing is selected)
    pub anchor: usize,
}

fn byte_of(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

fn len(s: &str) -> usize {
    s.chars().count()
}

/// Start of the word before `pos` (Ctrl+Left): skip spaces, then the run of non-spaces.
fn word_left(s: &str, pos: usize) -> usize {
    let cs: Vec<char> = s.chars().collect();
    let mut i = pos.min(cs.len());
    while i > 0 && cs[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !cs[i - 1].is_whitespace() {
        i -= 1;
    }
    i
}

fn word_right(s: &str, pos: usize) -> usize {
    let cs: Vec<char> = s.chars().collect();
    let mut i = pos.min(cs.len());
    while i < cs.len() && !cs[i].is_whitespace() {
        i += 1;
    }
    while i < cs.len() && cs[i].is_whitespace() {
        i += 1;
    }
    i
}

impl TextEdit {
    /// The cursor at the end, nothing selected (a field that gets focus by Tab).
    pub fn at_end(s: &str) -> TextEdit {
        let n = len(s);
        TextEdit { cursor: n, anchor: n }
    }

    pub fn select_all(&mut self, s: &str) {
        self.anchor = 0;
        self.cursor = len(s);
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    /// `(from, to)` in characters.
    pub fn range(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    pub fn clamp(&mut self, s: &str) {
        let n = len(s);
        self.cursor = self.cursor.min(n);
        self.anchor = self.anchor.min(n);
    }

    fn delete_selection(&mut self, s: &mut String) -> bool {
        if !self.has_selection() {
            return false;
        }
        let (a, b) = self.range();
        let (ba, bb) = (byte_of(s, a), byte_of(s, b));
        s.replace_range(ba..bb, "");
        self.cursor = a;
        self.anchor = a;
        true
    }

    /// Typed text replaces the selection; control characters are dropped. Returns whether the text changed.
    pub fn insert(&mut self, s: &mut String, text: &str) -> bool {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            return false;
        }
        self.delete_selection(s);
        let at = byte_of(s, self.cursor);
        s.insert_str(at, &clean);
        self.cursor += len(&clean);
        self.anchor = self.cursor;
        true
    }

    fn move_to(&mut self, pos: usize, shift: bool) {
        self.cursor = pos;
        if !shift {
            self.anchor = pos;
        }
    }

    /// A key on the field. Returns `(text changed, key consumed)`; Enter / Escape / Tab are not consumed (the field's owner decides).
    pub fn key(&mut self, s: &mut String, key: Key, mods: Mods) -> (bool, bool) {
        let n = len(s);
        match key {
            Key::Left => {
                let to = if mods.ctrl {
                    word_left(s, self.cursor)
                } else if self.has_selection() && !mods.shift {
                    self.range().0
                } else {
                    self.cursor.saturating_sub(1)
                };
                self.move_to(to, mods.shift);
                (false, true)
            }
            Key::Right => {
                let to = if mods.ctrl {
                    word_right(s, self.cursor)
                } else if self.has_selection() && !mods.shift {
                    self.range().1
                } else {
                    (self.cursor + 1).min(n)
                };
                self.move_to(to, mods.shift);
                (false, true)
            }
            Key::Home => {
                self.move_to(0, mods.shift);
                (false, true)
            }
            Key::End => {
                self.move_to(n, mods.shift);
                (false, true)
            }
            Key::Backspace => {
                if self.delete_selection(s) {
                    return (true, true);
                }
                if self.cursor == 0 {
                    return (false, true);
                }
                let from = if mods.ctrl { word_left(s, self.cursor) } else { self.cursor - 1 };
                let (bf, bt) = (byte_of(s, from), byte_of(s, self.cursor));
                s.replace_range(bf..bt, "");
                self.move_to(from, false);
                (true, true)
            }
            Key::Delete => {
                if self.delete_selection(s) {
                    return (true, true);
                }
                if self.cursor >= n {
                    return (false, true);
                }
                let to = if mods.ctrl { word_right(s, self.cursor) } else { self.cursor + 1 };
                let (bf, bt) = (byte_of(s, self.cursor), byte_of(s, to));
                s.replace_range(bf..bt, "");
                (true, true)
            }
            Key::Char('a') if mods.ctrl => {
                self.select_all(s);
                (false, true)
            }
            _ => (false, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(shift: bool, ctrl: bool) -> Mods {
        Mods { shift, ctrl, alt: false }
    }

    #[test]
    fn typing_inserts_at_the_cursor_and_replaces_a_selection() {
        let mut s = String::from("abcd");
        let mut e = TextEdit { cursor: 2, anchor: 2 };
        assert!(e.insert(&mut s, "XY"));
        assert_eq!((s.as_str(), e.cursor), ("abXYcd", 4));
        e.anchor = 1;
        assert!(e.insert(&mut s, "-"));
        assert_eq!((s.as_str(), e.cursor, e.anchor), ("a-cd", 2, 2));
    }

    #[test]
    fn control_characters_are_not_text() {
        let mut s = String::new();
        let mut e = TextEdit::default();
        assert!(!e.insert(&mut s, "\n\t"));
        assert_eq!(s, "");
    }

    #[test]
    fn backspace_and_delete_work_on_characters_not_bytes() {
        let mut s = String::from("aёb");
        let mut e = TextEdit::at_end(&s);
        assert_eq!(e.key(&mut s, Key::Backspace, m(false, false)), (true, true));
        assert_eq!(s, "aё");
        assert_eq!(e.key(&mut s, Key::Left, m(false, false)), (false, true));
        assert_eq!(e.key(&mut s, Key::Delete, m(false, false)), (true, true));
        assert_eq!(s, "a");
        assert_eq!(e.key(&mut s, Key::Delete, m(false, false)), (false, true));
    }

    #[test]
    fn shift_extends_and_ctrl_a_selects_all() {
        let mut s = String::from("hello world");
        let mut e = TextEdit::at_end(&s);
        e.key(&mut s, Key::Left, m(true, false));
        e.key(&mut s, Key::Left, m(true, false));
        assert_eq!(e.range(), (9, 11));
        e.key(&mut s, Key::Char('a'), m(false, true));
        assert_eq!(e.range(), (0, 11));
        assert_eq!(e.key(&mut s, Key::Backspace, m(false, false)), (true, true));
        assert_eq!(s, "");
    }

    #[test]
    fn word_moves_skip_spaces() {
        let s = String::from("one two  three");
        assert_eq!(word_left(&s, 14), 9);
        assert_eq!(word_left(&s, 9), 4);
        assert_eq!(word_right(&s, 0), 4);
        assert_eq!(word_right(&s, 4), 9);
    }

    #[test]
    fn enter_and_escape_are_left_to_the_owner() {
        let mut s = String::from("x");
        let mut e = TextEdit::at_end(&s);
        assert_eq!(e.key(&mut s, Key::Enter, m(false, false)), (false, false));
        assert_eq!(e.key(&mut s, Key::Escape, m(false, false)), (false, false));
    }
}

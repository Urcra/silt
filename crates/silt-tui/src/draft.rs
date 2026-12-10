//! The prompt being written: its text, where the cursor is, and its lines
//! as the composer shows them.

use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    /// The cursor, as a byte offset into `text`.
    pub cursor: usize,
}

impl Draft {
    pub fn new(text: String) -> Self {
        Self { cursor: text.len(), text }
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn insert(&mut self, text: &str) {
        // Pasted text can carry the terminal's line ends.
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        self.text.insert_str(self.cursor, &text);
        self.cursor += text.len();
    }

    pub fn backspace(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
            self.text.remove(self.cursor);
        }
    }

    pub fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    pub fn left(&mut self) {
        if let Some(c) = self.text[..self.cursor].chars().next_back() {
            self.cursor -= c.len_utf8();
        }
    }

    pub fn right(&mut self) {
        if let Some(c) = self.text[self.cursor..].chars().next() {
            self.cursor += c.len_utf8();
        }
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |at| self.cursor + at)
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// Moves to the line above or below, at the same column where it can.
    pub fn vertical(&mut self, down: bool) {
        let start = self.line_start();
        let column = self.text[start..self.cursor].chars().count();
        let target = if down {
            let end = self.line_end();
            if end == self.text.len() {
                return;
            }
            end + 1
        } else {
            if start == 0 {
                return;
            }
            self.text[..start - 1].rfind('\n').map_or(0, |at| at + 1)
        };
        let line = self.text[target..].split('\n').next().unwrap_or_default();
        self.cursor = target + line.char_indices().nth(column).map_or(line.len(), |(at, _)| at);
    }

    /// Deletes the word before the cursor, with the spaces after it.
    pub fn delete_word(&mut self) {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end_matches(' ');
        let start = trimmed.rfind([' ', '\n']).map_or(0, |at| at + 1);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn delete_to_start(&mut self) {
        let start = self.line_start();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn delete_to_end(&mut self) {
        let end = self.line_end();
        self.text.replace_range(self.cursor..end, "");
    }

    /// Its rows `width` columns wide, and the cursor's row and column.
    pub fn rows(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = vec![String::new()];
        let mut used = 0;
        let mut cursor = (0, 0);
        for (at, c) in self.text.char_indices() {
            if at == self.cursor {
                cursor = (rows.len() - 1, used);
            }
            if c == '\n' {
                rows.push(String::new());
                used = 0;
                continue;
            }
            let w = c.width().unwrap_or(0);
            if used + w > width {
                rows.push(String::new());
                used = 0;
            }
            rows.last_mut().expect("a row").push(c);
            used += w;
        }
        if self.cursor >= self.text.len() {
            if used >= width {
                rows.push(String::new());
                used = 0;
            }
            cursor = (rows.len() - 1, used);
        }
        (rows, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_keeps_the_cursor_on_its_character() {
        let mut draft = Draft::new("héllo world".to_owned());
        draft.delete_word();
        assert_eq!(draft.text, "héllo ");
        draft.left();
        draft.left();
        draft.backspace();
        assert_eq!(draft.text, "hélo ");
        draft.insert("p\r\nx");
        assert_eq!((draft.text.as_str(), draft.cursor), ("hélp\nxo ", 7));
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut draft = Draft::new("first line\nab\nthird".to_owned());
        draft.vertical(false);
        assert_eq!(&draft.text[draft.cursor..], "\nthird");
        draft.vertical(false);
        draft.home();
        draft.right();
        draft.vertical(true);
        assert_eq!(&draft.text[draft.cursor..], "b\nthird");
    }

    #[test]
    fn rows_wrap_and_place_the_cursor() {
        let draft = Draft::new("abcdef\ngh".to_owned());
        assert_eq!(draft.rows(4), (vec!["abcd".to_owned(), "ef".to_owned(), "gh".to_owned()], (2, 2)));
        let draft = Draft { text: "abcd".to_owned(), cursor: 2 };
        assert_eq!(draft.rows(4).1, (0, 2));
        assert_eq!(Draft::new("abcd".to_owned()).rows(4), (vec!["abcd".to_owned(), String::new()], (1, 0)));
    }
}

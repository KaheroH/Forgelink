//! One-line text entry for the prompts (notes, filters, dates): word-wrapped to the box's width
//! so it grows with what's typed, with a cursor that moves through the text.
//!
//! The box does its own wrapping, rather than leaving it to `Paragraph`, so the rows it draws
//! are the rows the cursor moves between: Up and Down keep the column across wrapped rows.
//!
//! Keys: Left/Right (C-b/C-f) by character, C-Left/C-Right (A-b/A-f) by word, Home/End
//! (C-a/C-e), Up/Down by wrapped row; Backspace and Delete (C-d) a character, C-w and
//! A-Backspace the word before, C-u to the start, C-k to the end.

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TextBox {
    text: String,
    /// A byte offset on a character boundary, `0..=text.len()`.
    cursor: usize,
    /// The inner width it was last drawn at, which Up and Down move across rows of.
    drawn: std::cell::Cell<u16>,
}

fn width(c: char) -> usize {
    c.width().unwrap_or(0)
}

impl TextBox {
    /// `text` with the cursor at its end.
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor = text.len();
        Self { text, cursor, drawn: std::cell::Cell::new(60) }
    }

    /// The inner width it was last drawn at (60 before the first draw).
    pub fn drawn(&self) -> u16 {
        self.drawn.get()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Apply an editing or movement key. False when the key isn't one of the box's, so the
    /// prompt can give it a meaning (Enter, Esc). Up and Down need the box's inner width.
    pub fn handle(&mut self, key: &KeyEvent, inner: u16) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Char('b') if alt => self.cursor = self.word_left(),
            KeyCode::Char('f') if alt => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.char_left(),
            KeyCode::Char('b') if ctrl => self.cursor = self.char_left(),
            KeyCode::Right => self.cursor = self.char_right(),
            KeyCode::Char('f') if ctrl => self.cursor = self.char_right(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Char('e') if ctrl => self.cursor = self.text.len(),
            KeyCode::Up => self.cursor = self.row_move(inner, -1),
            KeyCode::Down => self.cursor = self.row_move(inner, 1),
            KeyCode::Backspace if alt => self.delete_to(self.word_left()),
            KeyCode::Char('w') if ctrl => self.delete_to(self.word_left()),
            KeyCode::Backspace => self.delete_to(self.char_left()),
            KeyCode::Delete => self.delete_to(self.char_right()),
            KeyCode::Char('d') if ctrl => self.delete_to(self.char_right()),
            KeyCode::Char('u') if ctrl => self.delete_to(0),
            KeyCode::Char('k') if ctrl => self.delete_to(self.text.len()),
            KeyCode::Char(c) if !ctrl && !alt => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => return false,
        }
        true
    }

    /// Delete between the cursor and `to`, either side of it, leaving the cursor at the gap.
    fn delete_to(&mut self, to: usize) {
        let (a, b) = (to.min(self.cursor), to.max(self.cursor));
        self.text.replace_range(a..b, "");
        self.cursor = a;
    }

    fn char_left(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn char_right(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// The start of the word before the cursor: back over spaces, then over the word.
    fn word_left(&self) -> usize {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end_matches(char::is_whitespace);
        trimmed.rfind(char::is_whitespace).map_or(0, |i| i + trimmed[i..].chars().next().map_or(1, char::len_utf8))
    }

    /// The end of the word after the cursor: forward over spaces, then over the word.
    fn word_right(&self) -> usize {
        let after = &self.text[self.cursor..];
        let skipped = after.len() - after.trim_start_matches(char::is_whitespace).len();
        let rest = &after[skipped..];
        self.cursor + skipped + rest.find(char::is_whitespace).unwrap_or(rest.len())
    }

    /// The rows the text wraps to at `inner` columns, as byte ranges `start..end` that tile
    /// `0..=text.len()`: the end-of-text position (where the cursor sits after the last
    /// character) takes a cell, as if the text ended in a space. Rows break after the last space
    /// that fits, and a word longer than a row is cut.
    pub fn rows(&self, inner: u16) -> Vec<(usize, usize)> {
        let inner = usize::from(inner.max(1));
        let cells: Vec<(usize, usize, bool)> = self
            .text
            .char_indices()
            .map(|(i, c)| (i, width(c), c == ' '))
            .chain(std::iter::once((self.text.len(), 1, true)))
            .collect();
        let end = self.text.len() + 1;
        let mut rows = vec![];
        let (mut start, mut col, mut last_break) = (0, 0, None::<usize>);
        let mut k = 0;
        while k < cells.len() {
            let (i, w, space) = cells[k];
            if col + w > inner && i > start {
                // Break after the last space on the row, or here if there's none.
                let at = last_break.filter(|b| *b > start).unwrap_or(i);
                rows.push((start, at));
                start = at;
                col = 0;
                last_break = None;
                // Recount from the new row's start.
                k = cells.iter().position(|c| c.0 == at).unwrap_or(k);
                continue;
            }
            col += w;
            if space {
                last_break = Some(cells.get(k + 1).map_or(end, |c| c.0));
            }
            k += 1;
        }
        rows.push((start, end));
        rows
    }

    /// The row the cursor is on, and its column there.
    pub fn cursor_at(&self, inner: u16) -> (usize, usize) {
        let rows = self.rows(inner);
        let row = rows.iter().position(|(s, e)| (*s..*e).contains(&self.cursor)).unwrap_or(rows.len() - 1);
        let col = self.text[rows[row].0..self.cursor].chars().map(width).sum();
        (row, col)
    }

    /// The cursor moved `by` wrapped rows, keeping its column where the row is long enough.
    fn row_move(&self, inner: u16, by: isize) -> usize {
        let rows = self.rows(inner);
        let (row, col) = self.cursor_at(inner);
        let Some(target) = row.checked_add_signed(by).filter(|r| *r < rows.len()) else {
            // Past the first or last row: to the start or the end, as a text field does.
            return if by < 0 { 0 } else { self.text.len() };
        };
        let (start, end) = rows[target];
        let mut at = start;
        let mut used = 0;
        for (i, c) in self.text[start..end.min(self.text.len())].char_indices() {
            let next = start + i + c.len_utf8();
            if used + width(c) > col || next >= end {
                break;
            }
            used += width(c);
            at = next;
        }
        at
    }

    /// The wrapped rows as lines, with the cursor's cell reversed. Remembers `inner` for Up
    /// and Down.
    pub fn lines(&self, inner: u16) -> Vec<Line<'static>> {
        self.drawn.set(inner);
        let cursor = Style::new().add_modifier(Modifier::REVERSED);
        self.rows(inner)
            .into_iter()
            .map(|(start, end)| {
                let text_end = end.min(self.text.len());
                let mut spans = vec![];
                if (start..end).contains(&self.cursor) {
                    let under = self.text[self.cursor..].chars().next();
                    let after = self.cursor + under.map_or(0, char::len_utf8);
                    spans.push(Span::raw(self.text[start..self.cursor].to_string()));
                    spans.push(Span::styled(under.map_or(" ".into(), String::from), cursor));
                    spans.push(Span::raw(self.text[after.min(text_end)..text_end].to_string()));
                } else {
                    spans.push(Span::raw(self.text[start..text_end].to_string()));
                }
                Line::from(spans)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn ctrl(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn row_texts(t: &TextBox, inner: u16) -> Vec<String> {
        t.rows(inner).iter().map(|(s, e)| t.text[*s..(*e).min(t.text.len())].to_string()).collect()
    }

    #[test]
    fn rows_break_after_the_last_space_that_fits() {
        let t = TextBox::new("the water of life");
        assert_eq!(row_texts(&t, 10), ["the water ", "of life"]);
        assert_eq!(row_texts(&t, 40), ["the water of life"]);
        // A word longer than a row is cut.
        assert_eq!(row_texts(&TextBox::new("abcdefghij"), 4), ["abcd", "efgh", "ij"]);
        // The cursor after the last character takes a cell: a full row spills one.
        let full = TextBox::new("abcd");
        assert_eq!(full.rows(4).len(), 2);
        assert_eq!(full.cursor_at(4), (1, 0));
        assert_eq!(TextBox::new("").rows(10), [(0, 1)]);
    }

    #[test]
    fn typing_goes_in_at_the_cursor() {
        let mut t = TextBox::new("the of life");
        for _ in 0..7 {
            t.handle(&key(KeyCode::Left), 40);
        }
        for c in "water ".chars() {
            t.handle(&key(KeyCode::Char(c)), 40);
        }
        assert_eq!(t.text(), "the water of life");
        t.handle(&key(KeyCode::End), 40);
        t.handle(&key(KeyCode::Backspace), 40);
        assert_eq!(t.text(), "the water of lif");
        t.handle(&key(KeyCode::Home), 40);
        t.handle(&key(KeyCode::Delete), 40);
        assert_eq!(t.text(), "he water of lif");
    }

    #[test]
    fn words_move_and_delete() {
        let mut t = TextBox::new("the water  of life");
        t.handle(&ctrl(KeyCode::Left), 40);
        assert_eq!(&t.text()[t.cursor..], "life");
        t.handle(&ctrl(KeyCode::Left), 40);
        assert_eq!(&t.text()[t.cursor..], "of life");
        t.handle(&ctrl(KeyCode::Char('w')), 40);
        assert_eq!(t.text(), "the of life");
        t.handle(&ctrl(KeyCode::Right), 40);
        assert_eq!(&t.text()[t.cursor..], " life");
        t.handle(&ctrl(KeyCode::Char('k')), 40);
        assert_eq!(t.text(), "the of");
        t.handle(&ctrl(KeyCode::Char('u')), 40);
        assert_eq!(t.text(), "");
        assert!(!t.handle(&key(KeyCode::Enter), 40));
    }

    #[test]
    fn up_and_down_keep_the_column_across_wrapped_rows() {
        // Rows at 10: "the water " / "of life".
        let mut t = TextBox::new("the water of life");
        assert_eq!(t.cursor_at(10), (1, 7));
        t.handle(&key(KeyCode::Up), 10);
        assert_eq!(t.cursor_at(10), (0, 7));
        assert_eq!(&t.text()[t.cursor..], "er of life");
        t.handle(&key(KeyCode::Down), 10);
        assert_eq!(t.cursor_at(10), (1, 7));
        // Down from the last row goes to the end, Up from the first to the start.
        t.handle(&key(KeyCode::Down), 10);
        assert_eq!(t.cursor, t.text().len());
        t.handle(&key(KeyCode::Up), 10);
        t.handle(&key(KeyCode::Up), 10);
        assert_eq!(t.cursor, 0);
    }

    #[test]
    fn wide_and_multibyte_characters_keep_boundaries() {
        let mut t = TextBox::new("pp. 101–200 é");
        t.handle(&key(KeyCode::Left), 40);
        t.handle(&key(KeyCode::Left), 40);
        t.handle(&key(KeyCode::Backspace), 40);
        assert_eq!(t.text(), "pp. 101–20 é");
        t.handle(&ctrl(KeyCode::Left), 40);
        t.handle(&key(KeyCode::Right), 40);
        t.handle(&key(KeyCode::Right), 40);
        t.handle(&key(KeyCode::Right), 40);
        t.handle(&key(KeyCode::Right), 40);
        assert_eq!(&t.text()[t.cursor..], "20 é");
    }
}

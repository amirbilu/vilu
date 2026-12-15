//! A window shows one buffer and holds the cursor and scroll position for it.

use ratatui::{layout::Rect, text::Line};

use super::buffer::Buffer;

#[derive(Clone, Copy, Debug)]
pub enum Motion {
    Up(usize),
    Down(usize),
    Left,
    Right,
    LineStart,
    LineEnd,
    /// To a row; past the last one is the last.
    Row(usize),
    /// Scroll the text this many rows, down or up, the cursor with it.
    Scroll(isize),
    /// `w`, `b` or `e`: to the next word, back to one, to the end of one.
    Word(char),
}

#[derive(Clone, Copy, Default)]
pub struct Window {
    /// Cursor row in the buffer and display column in that row.
    pub row: usize,
    pub col: usize,
    /// The buffer row shown on the window's first line.
    pub top: usize,
    /// Where the window's text is on screen. Zero-sized when hidden.
    pub area: Rect,
    /// Keys go to the terminal in this window, and the view follows its output.
    pub insert: bool,
}

impl Window {
    pub fn is_visible(&self) -> bool {
        !self.area.is_empty()
    }

    pub fn apply(&mut self, motion: Motion, buffer: &Buffer) {
        let last_row = buffer.line_count().saturating_sub(1);
        let below = (self.area.height as usize).saturating_sub(1);
        match motion {
            Motion::Up(n) => self.row = self.row.saturating_sub(n),
            Motion::Down(n) => self.row = (self.row + n).min(last_row),
            Motion::Left => self.col = self.col.saturating_sub(1),
            Motion::Right => self.col += 1,
            Motion::LineStart => self.col = 0,
            Motion::LineEnd => self.col = usize::MAX,
            Motion::Row(row) => self.row = row.min(last_row),
            Motion::Scroll(rows) => {
                let top = self.top.saturating_add_signed(rows);
                self.top = top.min(last_row.saturating_sub(below));
                self.row = self.row.saturating_add_signed(rows).min(last_row);
            }
            Motion::Word(kind) => (self.row, self.col) = word(buffer, (self.row, self.col), kind),
        }
        self.sync(buffer);
    }

    /// Keep the cursor inside the buffer and the view on the cursor. A window
    /// in insert mode shows the end of its buffer instead.
    pub fn sync(&mut self, buffer: &Buffer) {
        let count = buffer.line_count();
        let height = self.area.height as usize;
        if self.insert {
            self.top = count.saturating_sub(height);
            return;
        }
        self.row = self.row.min(count.saturating_sub(1));
        let width = Line::from(buffer.line_text(self.row)).width();
        self.col = self.col.min(width.saturating_sub(1));

        if self.row < self.top {
            self.top = self.row;
        } else if height > 0 && self.row >= self.top + height {
            self.top = self.row + 1 - height;
        }
    }
}

/// Where `w`, `b` or `e` go from `at`, words being as vim has them: runs of
/// letters, digits and `_`, or of other marks; an empty line is one too.
fn word(buffer: &Buffer, at: (usize, usize), kind: char) -> (usize, usize) {
    let last = buffer.line_count().saturating_sub(1);
    let mut line = (at.0, Vec::new());
    // What a place holds: 0 blank (a line's end too), 1 a word's letter,
    // 2 another mark, 3 an empty line.
    let mut class = |(row, col): (usize, usize)| {
        if line.0 != row || line.1.is_empty() {
            line = (row, buffer.line_text(row).chars().collect());
        }
        match line.1.get(col) {
            None if col == 0 => 3,
            None => 0,
            Some(c) if c.is_whitespace() => 0,
            Some(c) if c.is_alphanumeric() || *c == '_' => 1,
            Some(_) => 2,
        }
    };
    let width = |row| buffer.line_text(row).chars().count();
    let step = |(row, col): (usize, usize), on: bool| match on {
        true if col < width(row) => Some((row, col + 1)),
        true => (row < last).then(|| (row + 1, 0)),
        false if col > 0 => Some((row, col - 1)),
        false => row.checked_sub(1).map(|row| (row, width(row))),
    };
    let (on, mut at) = (kind != 'b', at);
    let start = class(at);
    // `w` first leaves the word it is in; `b` and `e` first move off it.
    if kind == 'w' {
        while start != 0 && class(at) == start {
            let Some(next) = step(at, true) else {
                return at;
            };
            at = next;
        }
    } else if let Some(next) = step(at, on) {
        at = next;
    }
    while class(at) == 0 {
        let Some(next) = step(at, on) else { return at };
        at = next;
    }
    if kind != 'w' {
        let here = class(at);
        while let Some(next) = step(at, on).filter(|&next| class(next) == here && here != 3) {
            at = next;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree;

    #[test]
    fn motions_stay_inside_the_buffer() {
        // Rows: "/srv/project", "src/", "  main.rs", "Cargo.toml".
        let tree = tree::tests::sample();
        let buffer = Buffer::Tree(&tree);
        let mut window = Window {
            area: Rect::new(0, 0, 20, 10),
            ..Window::default()
        };

        window.apply(Motion::Down(1), &buffer);
        window.apply(Motion::LineEnd, &buffer);
        assert_eq!((window.row, window.col), (1, 3));
        window.apply(Motion::Right, &buffer);
        assert_eq!(window.col, 3);
        window.apply(Motion::Row(usize::MAX), &buffer);
        assert_eq!((window.row, window.col), (3, 3));
        window.apply(Motion::Down(5), &buffer);
        assert_eq!(window.row, 3);
        window.apply(Motion::Row(0), &buffer);
        window.apply(Motion::Up(1), &buffer);
        assert_eq!(window.row, 0);
    }

    #[test]
    fn view_scrolls_to_keep_the_cursor_visible() {
        let tree = tree::tests::sample();
        let buffer = Buffer::Tree(&tree);
        let mut window = Window {
            area: Rect::new(0, 0, 20, 2),
            ..Window::default()
        };

        window.apply(Motion::Row(usize::MAX), &buffer);
        assert_eq!(window.top, 2);
        window.apply(Motion::Up(1), &buffer);
        assert_eq!(window.top, 2);
        window.apply(Motion::Row(0), &buffer);
        assert_eq!(window.top, 0);
    }
}

//! A window shows one buffer and holds the cursor and scroll position for it.

use ratatui::{
    layout::{Constraint, Layout, Margin, Rect},
    text::Line,
};

use crate::buffer::Buffer;

/// The width of the column on the right.
const SIDE_WIDTH: u16 = 31;
/// Below this screen width, the side column is hidden.
const MIN_WIDTH_FOR_SIDE_WINDOWS: u16 = 60;

/// Where on the screen a window goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// One row across the top.
    Top,
    /// The large area where sessions and files open.
    Main,
    /// The column on the right, shared evenly.
    Side,
}

#[derive(Clone, Copy, Debug)]
pub enum Motion {
    Up(usize),
    Down(usize),
    Left,
    Right,
    LineStart,
    LineEnd,
    First,
    Last,
}

pub struct Window {
    /// Index into the app's buffers.
    pub buffer: usize,
    /// Cursor row in the buffer and display column in that row.
    pub row: usize,
    pub col: usize,
    /// The buffer row shown on the window's first line.
    pub top: usize,
    /// Where the window's text is on screen. Zero-sized when hidden.
    pub area: Rect,
    /// The window's whole share of the screen: `area` plus any padding.
    pub outer: Rect,
    pub place: Place,
    /// Keys go to the terminal in this window, and the view follows its output.
    pub insert: bool,
}

impl Window {
    pub fn new(buffer: usize, place: Place) -> Window {
        Window {
            buffer,
            row: 0,
            col: 0,
            top: 0,
            area: Rect::default(),
            outer: Rect::default(),
            place,
            insert: false,
        }
    }

    pub fn is_visible(&self) -> bool {
        !self.area.is_empty()
    }

    pub fn apply(&mut self, motion: Motion, buffer: &Buffer) {
        let last_row = buffer.line_count().saturating_sub(1);
        match motion {
            Motion::Up(n) => self.row = self.row.saturating_sub(n),
            Motion::Down(n) => self.row = (self.row + n).min(last_row),
            Motion::Left => self.col = self.col.saturating_sub(1),
            Motion::Right => self.col += 1,
            Motion::LineStart => self.col = 0,
            Motion::LineEnd => self.col = usize::MAX,
            Motion::First => self.row = 0,
            Motion::Last => self.row = last_row,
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

/// The side windows share a column on the right, one blank column away.
/// Left of it, the top windows get a row each and the main window has the
/// rest.
pub fn layout(area: Rect, windows: &mut [Window]) {
    let count = |place| windows.iter().filter(|w| w.place == place).count();
    let (top_count, side_count) = (count(Place::Top), count(Place::Side));

    let (left, side) = if side_count > 0 && area.width >= MIN_WIDTH_FOR_SIDE_WINDOWS {
        let [left, side] = Layout::horizontal([Constraint::Min(0), Constraint::Length(SIDE_WIDTH)])
            .spacing(1)
            .areas(area);
        (left, side)
    } else {
        (area, Rect::default())
    };
    let top_height = (top_count as u16).min(left.height / 2);
    let [top, main] =
        Layout::vertical([Constraint::Length(top_height), Constraint::Min(0)]).areas(left);
    let top_rows = Layout::vertical(vec![Constraint::Length(1); top_count]).split(top);
    let side_rows = Layout::vertical(vec![Constraint::Fill(1); side_count]).split(side);

    let (mut top_rows, mut side_rows) = (top_rows.iter(), side_rows.iter());
    for window in windows {
        let outer = match window.place {
            Place::Main => Some(&main),
            Place::Top => top_rows.next(),
            Place::Side => side_rows.next(),
        };
        window.outer = outer.copied().unwrap_or_default();
        window.area = match window.place {
            // Side windows keep a blank cell on the left and right, and
            // their bottom row for a hint.
            Place::Side => {
                let inner = window.outer.inner(Margin::new(1, 0));
                Rect::new(
                    inner.x,
                    inner.y,
                    inner.width,
                    inner.height.saturating_sub(1),
                )
            }
            _ => window.outer,
        }
        .intersection(window.outer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{buffer::Kind, tree};

    fn tree_buffer() -> Buffer {
        Buffer {
            name: "tree".into(),
            session: false,
            kind: Kind::Tree(tree::tests::sample()),
        }
    }

    #[test]
    fn motions_stay_inside_the_buffer() {
        // Rows: "/srv/project", "src/", "  main.rs", "Cargo.toml".
        let buffer = tree_buffer();
        let mut window = Window::new(0, Place::Main);
        window.area = Rect::new(0, 0, 20, 10);

        window.apply(Motion::Down(1), &buffer);
        window.apply(Motion::LineEnd, &buffer);
        assert_eq!((window.row, window.col), (1, 3));
        window.apply(Motion::Right, &buffer);
        assert_eq!(window.col, 3);
        window.apply(Motion::Last, &buffer);
        assert_eq!((window.row, window.col), (3, 3));
        window.apply(Motion::Down(5), &buffer);
        assert_eq!(window.row, 3);
        window.apply(Motion::First, &buffer);
        window.apply(Motion::Up(1), &buffer);
        assert_eq!(window.row, 0);
    }

    #[test]
    fn view_scrolls_to_keep_the_cursor_visible() {
        let buffer = tree_buffer();
        let mut window = Window::new(0, Place::Main);
        window.area = Rect::new(0, 0, 20, 2);

        window.apply(Motion::Last, &buffer);
        assert_eq!(window.top, 2);
        window.apply(Motion::Up(1), &buffer);
        assert_eq!(window.top, 2);
        window.apply(Motion::First, &buffer);
        assert_eq!(window.top, 0);
    }

    #[test]
    fn layout_places_the_tabs_the_main_window_and_the_side_column() {
        let mut windows = [
            Window::new(0, Place::Main),
            Window::new(1, Place::Side),
            Window::new(2, Place::Top),
        ];
        layout(Rect::new(0, 0, 100, 20), &mut windows);
        assert_eq!(windows[2].area, Rect::new(0, 0, 68, 1));
        assert_eq!(windows[0].area, Rect::new(0, 1, 68, 19));
        // The side column runs the full height, beside the tabs too.
        assert_eq!(windows[1].outer, Rect::new(69, 0, 31, 20));
        // Its text is inset by one cell on the left and right, above a row
        // kept for a hint.
        assert_eq!(windows[1].area, Rect::new(70, 0, 29, 19));

        // A narrow screen drops the side column but keeps the tabs.
        layout(Rect::new(0, 0, 59, 20), &mut windows);
        assert_eq!(windows[2].area, Rect::new(0, 0, 59, 1));
        assert_eq!(windows[0].area, Rect::new(0, 1, 59, 19));
        assert!(!windows[1].is_visible());
    }

    #[test]
    fn side_windows_share_the_column() {
        let mut windows = [
            Window::new(0, Place::Main),
            Window::new(1, Place::Side),
            Window::new(2, Place::Side),
        ];
        layout(Rect::new(0, 0, 100, 21), &mut windows);
        assert_eq!(windows[1].area, Rect::new(70, 0, 29, 10));
        assert_eq!(windows[2].area, Rect::new(70, 11, 29, 9));
    }
}

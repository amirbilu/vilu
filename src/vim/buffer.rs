//! Everything a window shows is a buffer: rows of text that a cursor can
//! move over, whatever produces them.

use ratatui::layout::Rect;

use crate::{
    agents::Agents, changes::Changes, diff::Diff, file::File, session::Terminal, tree::Tree,
};

/// What a window shows, borrowed for as long as it is looked at.
pub enum Buffer<'a> {
    Tree(&'a Tree),
    File(&'a File),
    Changes(&'a Changes),
    Diff(&'a Diff),
    /// A tab's terminal, read in Normal mode: what scrolled off, then its screen.
    Terminal(&'a Terminal),
    Agents(&'a Agents),
}

impl Buffer<'_> {
    pub fn line_count(&self) -> usize {
        match self {
            Buffer::Tree(tree) => tree.line_count(),
            Buffer::File(file) => file.line_count(),
            Buffer::Changes(changes) => changes.line_count(),
            Buffer::Diff(diff) => diff.line_count(),
            Buffer::Terminal(terminal) => terminal.line_count(),
            Buffer::Agents(agents) => agents.line_count(),
        }
    }

    /// The text of a row, without trailing blanks. Empty past the last row.
    pub fn line_text(&self, row: usize) -> String {
        match self {
            Buffer::Tree(tree) => tree.line_text(row),
            Buffer::File(file) => file.line_text(row),
            Buffer::Changes(changes) => changes.line_text(row),
            Buffer::Diff(diff) => diff.line_text(row),
            Buffer::Terminal(terminal) => terminal.line_text(row),
            Buffer::Agents(agents) => agents.line_text(row),
        }
    }

    /// The text of a row to search in: a diff's has both sides.
    pub fn search_text(&self, row: usize) -> String {
        match self {
            Buffer::Diff(diff) => diff.search_text(row),
            _ => self.line_text(row),
        }
    }

    /// Paint rows `top..` into `area`.
    pub fn render(&self, buf: &mut ratatui::buffer::Buffer, area: Rect, top: usize) {
        match self {
            Buffer::Tree(tree) => tree.render(buf, area, top),
            Buffer::File(file) => file.render(buf, area, top),
            Buffer::Changes(changes) => changes.render(buf, area, top),
            Buffer::Diff(diff) => diff.render(buf, area, top),
            Buffer::Terminal(terminal) => terminal.render(buf, area, top),
            Buffer::Agents(agents) => agents.render(buf, area, top),
        }
    }
}

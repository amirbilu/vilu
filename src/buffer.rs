//! Everything on screen is a buffer: rows of text that a window shows and a
//! cursor can move over, whatever produces them.

use ratatui::layout::Rect;

use crate::{
    changes::Changes, diff::Diff, file::File, sessions::Sessions, shell::Shell, tree::Tree,
};

/// What a window shows, borrowed from the app for as long as it is looked at.
pub enum Buffer<'a> {
    Terminal(&'a Shell),
    Tree(&'a Tree),
    File(&'a File),
    Sessions(&'a Sessions),
    Changes(&'a Changes),
    Diff(&'a Diff),
}

impl Buffer<'_> {
    pub fn line_count(&self) -> usize {
        match self {
            Buffer::Terminal(shell) => shell.line_count(),
            Buffer::Tree(tree) => tree.line_count(),
            Buffer::File(file) => file.line_count(),
            Buffer::Sessions(sessions) => sessions.line_count(),
            Buffer::Changes(changes) => changes.line_count(),
            Buffer::Diff(diff) => diff.line_count(),
        }
    }

    /// The text of a row, without trailing blanks. Empty past the last row.
    pub fn line_text(&self, row: usize) -> String {
        match self {
            Buffer::Terminal(shell) => shell.line_text(row),
            Buffer::Tree(tree) => tree.line_text(row),
            Buffer::File(file) => file.line_text(row),
            Buffer::Sessions(sessions) => sessions.line_text(row),
            Buffer::Changes(changes) => changes.line_text(row),
            Buffer::Diff(diff) => diff.line_text(row),
        }
    }

    /// The text of a row to search in.
    pub fn search_text(&self, row: usize) -> String {
        match self {
            Buffer::Diff(diff) => diff.search_text(row),
            _ => self.line_text(row),
        }
    }

    /// Paint rows `top..` into `area`.
    pub fn render(&self, buf: &mut ratatui::buffer::Buffer, area: Rect, top: usize) {
        match self {
            Buffer::Terminal(shell) => shell.render(buf, area, top),
            Buffer::Tree(tree) => tree.render(buf, area, top),
            Buffer::File(file) => file.render(buf, area, top),
            Buffer::Sessions(sessions) => sessions.render(buf, area, top),
            Buffer::Changes(changes) => changes.render(buf, area, top),
            Buffer::Diff(diff) => diff.render(buf, area, top),
        }
    }
}

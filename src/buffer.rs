//! Everything on screen is a buffer: rows of text that a window shows and a
//! cursor can move over, whatever produces them.

use ratatui::layout::Rect;

use crate::{file::File, sessions::Sessions, shell::Shell, tree::Tree};

pub enum Kind {
    Terminal(Shell),
    Tree(Tree),
    File(File),
    Sessions(Sessions),
    Changes(crate::changes::Changes),
    Diff(crate::diff::Diff),
}

pub struct Buffer {
    pub name: String,
    /// A terminal running the command the app was started for.
    pub session: bool,
    pub kind: Kind,
}

impl Buffer {
    pub fn line_count(&self) -> usize {
        match &self.kind {
            Kind::Terminal(shell) => shell.line_count(),
            Kind::Tree(tree) => tree.line_count(),
            Kind::File(file) => file.line_count(),
            Kind::Sessions(sessions) => sessions.line_count(),
            Kind::Changes(changes) => changes.line_count(),
            Kind::Diff(diff) => diff.line_count(),
        }
    }

    /// The text of a row, without trailing blanks. Empty past the last row.
    pub fn line_text(&self, row: usize) -> String {
        match &self.kind {
            Kind::Terminal(shell) => shell.line_text(row),
            Kind::Tree(tree) => tree.line_text(row),
            Kind::File(file) => file.line_text(row),
            Kind::Sessions(sessions) => sessions.line_text(row),
            Kind::Changes(changes) => changes.line_text(row),
            Kind::Diff(diff) => diff.line_text(row),
        }
    }

    /// Paint rows `top..` into `area`.
    pub fn render(&self, buf: &mut ratatui::buffer::Buffer, area: Rect, top: usize) {
        match &self.kind {
            Kind::Terminal(shell) => shell.render(buf, area, top),
            Kind::Tree(tree) => tree.render(buf, area, top),
            Kind::File(file) => file.render(buf, area, top),
            Kind::Sessions(sessions) => sessions.render(buf, area, top),
            Kind::Changes(changes) => changes.render(buf, area, top),
            Kind::Diff(diff) => diff.render(buf, area, top),
        }
    }

    pub fn shell(&self) -> Option<&Shell> {
        match &self.kind {
            Kind::Terminal(shell) => Some(shell),
            _ => None,
        }
    }

    pub fn tree_mut(&mut self) -> Option<&mut Tree> {
        match &mut self.kind {
            Kind::Tree(tree) => Some(tree),
            _ => None,
        }
    }
}

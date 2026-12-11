//! The running sessions as a row of tabs, ending in one that starts a new session.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
};

use crate::theme::{ACTIVE_TAB, BAR, DIVIDER, INACTIVE_TAB, NEW_TAB};

/// Longer session names are cut to this many characters.
const MAX_NAME: usize = 24;
const SEPARATOR: &str = "│";

pub struct Row {
    /// The id of the session's terminal.
    pub terminal: usize,
    pub name: String,
    /// The session the main window shows, or last showed.
    pub current: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    /// A session, by its terminal id.
    Session(usize),
    New,
}

#[derive(Default)]
pub struct Sessions {
    pub rows: Vec<Row>,
}

/// One tab: its label padded with a blank on each side.
struct Slot {
    /// The column of the leading blank.
    start: usize,
    text: String,
    width: usize,
    tab: Tab,
}

impl Slot {
    /// Where the cursor sits on this tab: the label's first character.
    fn cursor(&self) -> usize {
        self.start + 1
    }
}

impl Sessions {
    /// Every tab in order, one separator column apart.
    fn slots(&self) -> Vec<Slot> {
        let sessions = self.rows.iter().enumerate().map(|(i, row)| {
            let name: String = row.name.chars().take(MAX_NAME).collect();
            (format!(" {} {name} ", i + 1), Tab::Session(row.terminal))
        });
        let mut start = 0;
        let mut slots = Vec::new();
        for (text, tab) in sessions.chain([(" + ".to_string(), Tab::New)]) {
            let width = Line::from(text.as_str()).width();
            slots.push(Slot {
                start,
                text,
                width,
                tab,
            });
            start += width + 1;
        }
        slots
    }

    pub fn line_count(&self) -> usize {
        1
    }

    pub fn line_text(&self, row: usize) -> String {
        if row > 0 {
            return String::new();
        }
        let texts: Vec<String> = self.slots().into_iter().map(|slot| slot.text).collect();
        texts.join(SEPARATOR).trim_end().to_string()
    }

    /// The tab at a column. A separator belongs to the tab before it.
    pub fn tab_at(&self, col: usize) -> Tab {
        let slots = self.slots();
        let at = slots.iter().rev().find(|slot| slot.start <= col);
        at.map_or(Tab::New, |slot| slot.tab)
    }

    /// The cursor column of the next tab, or the previous one. Stays put at
    /// either end.
    pub fn step(&self, col: usize, forward: bool) -> usize {
        let cursors = self.slots().into_iter().map(|slot| slot.cursor());
        let target = match forward {
            true => cursors.filter(|&cursor| cursor > col).min(),
            false => cursors.filter(|&cursor| cursor < col).max(),
        };
        target.unwrap_or(col)
    }

    /// The cursor column of the current session's tab.
    pub fn current_col(&self) -> usize {
        let current = self.rows.iter().position(|row| row.current);
        current.map_or(0, |i| self.slots()[i].cursor())
    }

    /// Paint the tab bar into `area`: the current session's tab filled in,
    /// the others dim, with a divider after each.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        if top > 0 || area.height == 0 {
            return;
        }
        let bar = Rect::new(area.x, area.y, area.width, 1);
        buf.set_style(bar, Style::new().bg(BAR));
        let width = area.width as usize;
        for (i, slot) in self.slots().into_iter().enumerate() {
            if slot.start >= width {
                break;
            }
            let style = match self.rows.get(i) {
                Some(row) if row.current => Style::new()
                    .fg(BAR)
                    .bg(ACTIVE_TAB)
                    .add_modifier(Modifier::BOLD),
                Some(_) => Style::new().fg(INACTIVE_TAB).bg(BAR),
                None => Style::new()
                    .fg(NEW_TAB)
                    .bg(BAR)
                    .add_modifier(Modifier::BOLD),
            };
            let x = area.x + slot.start as u16;
            buf.set_stringn(x, area.y, &slot.text, width - slot.start, style);
            let divider = slot.start + slot.width;
            if slot.tab != Tab::New && divider < width {
                let style = Style::new().fg(DIVIDER).bg(BAR);
                buf.set_stringn(area.x + divider as u16, area.y, SEPARATOR, 1, style);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Sessions {
        let row = |terminal, name: &str, current| Row {
            terminal,
            name: name.into(),
            current,
        };
        Sessions {
            rows: vec![row(4, "claude", false), row(9, "fix the bug", true)],
        }
    }

    #[test]
    fn tabs_are_numbered_and_end_with_a_new_session_tab() {
        // Columns:  0         1         2
        //           01234567890123456789012345678
        let text = " 1 claude │ 2 fix the bug │ +";
        let sessions = sessions();
        assert_eq!(sessions.line_text(0), text);
        assert_eq!(sessions.tab_at(0), Tab::Session(4));
        assert_eq!(sessions.tab_at(10), Tab::Session(4));
        assert_eq!(sessions.tab_at(11), Tab::Session(9));
        assert_eq!(sessions.tab_at(28), Tab::New);
        assert_eq!(sessions.current_col(), 12);
    }

    #[test]
    fn step_moves_from_tab_to_tab() {
        let sessions = sessions();
        assert_eq!(sessions.step(1, true), 12);
        assert_eq!(sessions.step(13, true), 28);
        assert_eq!(sessions.step(28, true), 28);
        assert_eq!(sessions.step(28, false), 12);
        assert_eq!(sessions.step(13, false), 12);
        assert_eq!(sessions.step(1, false), 1);
    }

    #[test]
    fn long_names_are_cut() {
        let mut sessions = sessions();
        sessions.rows[0].name = "x".repeat(40);
        assert_eq!(sessions.line_text(0).find(" │ 2 "), Some(3 + MAX_NAME));
    }

    #[test]
    fn the_current_tab_is_filled_and_the_bar_spans_the_row() {
        let sessions = sessions();
        let area = Rect::new(0, 0, 40, 1);
        let mut buf = Buffer::empty(area);
        sessions.render(&mut buf, area, 0);
        assert_eq!((buf[(1, 0)].fg, buf[(1, 0)].bg), (INACTIVE_TAB, BAR));
        assert_eq!(
            (buf[(10, 0)].symbol(), buf[(10, 0)].fg),
            (SEPARATOR, DIVIDER)
        );
        assert_eq!((buf[(12, 0)].fg, buf[(12, 0)].bg), (BAR, ACTIVE_TAB));
        assert_eq!((buf[(28, 0)].symbol(), buf[(28, 0)].fg), ("+", NEW_TAB));
        assert_eq!(buf[(39, 0)].bg, BAR);
    }
}

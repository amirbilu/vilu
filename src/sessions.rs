//! The running sessions as a row of tabs.

use ratatui::{buffer::Buffer, layout::Rect, style::Style, text::Line};

use crate::theme::{ACTIVE_TAB, BAR, CHANGES, DIVIDER, INACTIVE_TAB};

/// Longer session names are cut to this many characters.
const MAX_NAME: usize = 24;
const SEPARATOR: &str = "│";

pub struct Row {
    pub name: String,
    /// The session the main window shows, or last showed.
    pub current: bool,
    /// Its agent stopped while it was out of sight.
    pub waiting: bool,
}

#[derive(Default)]
pub struct Sessions {
    pub rows: Vec<Row>,
}

impl Sessions {
    /// Each tab's label, padded with a blank on each side.
    fn labels(&self) -> impl Iterator<Item = String> {
        self.rows.iter().enumerate().map(|(i, row)| {
            let name: String = row.name.chars().take(MAX_NAME).collect();
            format!(" {} {name} ", i + 1)
        })
    }

    pub fn line_count(&self) -> usize {
        1
    }

    pub fn line_text(&self, row: usize) -> String {
        if row > 0 {
            return String::new();
        }
        let labels: Vec<String> = self.labels().collect();
        labels.join(SEPARATOR).trim_end().to_string()
    }

    /// Paint the tab bar into `area`: the current session's tab filled in,
    /// the others dim, with a divider after each. One that stopped out of
    /// sight is filled in the color of the changes.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        if top > 0 || area.height == 0 {
            return;
        }
        let bar = Rect::new(area.x, area.y, area.width, 1);
        buf.set_style(bar, Style::new().bg(BAR));
        let width = area.width as usize;
        let mut start = 0;
        for (row, label) in self.rows.iter().zip(self.labels()) {
            if start >= width {
                break;
            }
            let style = match (row.waiting, row.current) {
                (true, _) => Style::new().fg(BAR).bg(CHANGES).bold(),
                (false, true) => Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
                (false, false) => Style::new().fg(INACTIVE_TAB).bg(BAR),
            };
            let x = area.x + start as u16;
            buf.set_stringn(x, area.y, &label, width - start, style);
            let divider = start + Line::from(label.as_str()).width();
            if divider < width {
                let style = Style::new().fg(DIVIDER).bg(BAR);
                buf.set_stringn(area.x + divider as u16, area.y, SEPARATOR, 1, style);
            }
            start = divider + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sessions() -> Sessions {
        let row = |name: &str, current| Row {
            name: name.into(),
            current,
            waiting: false,
        };
        Sessions {
            rows: vec![row("claude", false), row("fix the bug", true)],
        }
    }

    #[test]
    fn tabs_are_numbered() {
        assert_eq!(sessions().line_text(0), " 1 claude │ 2 fix the bug");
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
        assert_eq!(buf[(39, 0)].bg, BAR);

        // A tab whose agent stopped out of sight stands out.
        let mut sessions = sessions;
        sessions.rows[0].waiting = true;
        sessions.render(&mut buf, area, 0);
        assert_eq!((buf[(1, 0)].fg, buf[(1, 0)].bg), (BAR, CHANGES));
    }
}

//! The row of tabs along the top.

use ratatui::{Frame, layout::Rect, style::Style, text::Line};

use crate::{
    app::{App, View},
    theme::{ACTIVE_TAB, BAR, DIVIDER, INACTIVE_TAB},
};

/// Longest a tab's name is shown.
const NAME: usize = 24;

pub fn draw(frame: &mut Frame, area: Rect, app: &App, view: &View) {
    let buf = frame.buffer_mut();
    buf.set_style(area, Style::new().bg(BAR));
    let width = area.width as usize;
    let mut start = 0;
    for (at, tab) in app.tabs.iter().enumerate() {
        if start >= width {
            break;
        }
        let name: String = tab.name.chars().take(NAME).collect();
        let label = format!(" {} {name} ", at + 1);
        let style = match view.tab == Some(tab.id) {
            true => Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
            false => Style::new().fg(INACTIVE_TAB).bg(BAR),
        };
        buf.set_stringn(area.x + start as u16, area.y, &label, width - start, style);
        let divider = start + Line::from(label.as_str()).width();
        if divider < width {
            let style = Style::new().fg(DIVIDER).bg(BAR);
            buf.set_stringn(area.x + divider as u16, area.y, "│", 1, style);
        }
        start = divider + 1;
    }
}

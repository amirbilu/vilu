//! The row of tabs along the top.

use ratatui::{Frame, layout::Rect, style::Style, text::Line};

use crate::{
    app::{App, View},
    theme::{ACTIVE_TAB, BAR, CHANGES, DIVIDER, INACTIVE_TAB},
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
        // One whose program rang the bell out of sight stands out, in the
        // color of the changes, as in vilu1.
        let style = match (tab.rang, view.tab == Some(tab.id)) {
            (true, _) => Style::new().fg(BAR).bg(CHANGES).bold(),
            (false, true) => Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
            (false, false) => Style::new().fg(INACTIVE_TAB).bg(BAR),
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

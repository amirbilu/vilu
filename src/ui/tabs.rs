//! The row of tabs along the top.

use ratatui::{Frame, layout::Rect, style::Style, text::Line};

use crate::{
    app::{App, State, View},
    theme::{ACTIVE_TAB, BAR, CHANGES, INACTIVE_TAB},
};

/// Longest a tab's name is shown.
const NAME: usize = 24;

const TURNING: [char; 4] = ['◐', '◓', '◑', '◒'];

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
        // An agent at work turns, a quarter every half second.
        let label = match tab.state {
            Some(State::Working) => {
                let turn = (app.started.elapsed().as_millis() / 500) as usize % TURNING.len();
                format!(" {} {name} {} ", at + 1, TURNING[turn])
            }
            _ => format!(" {} {name} ", at + 1),
        };
        // One whose program rang the bell out of sight stands out, in the
        // color of the changes, as in vilu1; as does one whose agent waits
        // for you, until it goes on.
        let calls = tab.rang || tab.state == Some(State::Waiting);
        let style = match (calls, view.tab == Some(tab.id)) {
            (true, _) => Style::new().fg(BAR).bg(CHANGES).bold(),
            (false, true) => Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
            (false, false) => Style::new().fg(INACTIVE_TAB).bg(BAR),
        };
        buf.set_stringn(area.x + start as u16, area.y, &label, width - start, style);
        // Side by side, as vim's tab line has them: the blanks around each
        // name keep them apart.
        start += Line::from(label.as_str()).width();
    }
}

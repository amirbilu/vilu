//! The row of sessions along the top, and the mode at its end.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Style, Stylize},
    text::{Line, Span},
};

use super::ACCENT;
use crate::app::{App, Mode, View};

/// Longest a tab's name is shown.
const NAME: usize = 24;

pub fn draw(frame: &mut Frame, area: Rect, app: &App, view: &View) {
    let mode = match view.mode {
        Mode::Agent => Span::from(" AGENT ").black().on_green().bold(),
        Mode::Normal => Span::from(" NORMAL ").black().bg(ACCENT).bold(),
    };
    let spans: Vec<Span> = app
        .tabs
        .iter()
        .enumerate()
        .map(|(at, tab)| {
            let name: String = tab.name.chars().take(NAME).collect();
            let label = format!(" {} {name} ", at + 1);
            match view.tab == Some(tab.id) {
                true => Span::styled(label, Style::new().fg(Color::Black).bg(ACCENT).bold()),
                false => Span::from(label).dim(),
            }
        })
        .collect();
    // The mode keeps the right end; the tabs give way to it.
    let room = area.width.saturating_sub(mode.width() as u16);
    frame.render_widget(
        Line::from(spans),
        Rect {
            width: room,
            ..area
        },
    );
    frame.render_widget(Line::from(mode).right_aligned(), area);
}

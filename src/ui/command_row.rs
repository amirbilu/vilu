//! The bottom row: a `:` command being typed, or a message, or a hint.

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Stylize,
    text::Line,
};

use crate::app::{Mode, View};

pub fn draw(frame: &mut Frame, area: Rect, view: &View) {
    if let Some(command) = &view.command {
        frame.render_widget(Line::from(format!(":{command}")), area);
        let x = area.x + 1 + command.chars().count() as u16;
        frame.set_cursor_position(Position::new(x.min(area.right().saturating_sub(1)), area.y));
        return;
    }
    let line = match (&view.message, view.mode) {
        (Some(message), _) => Line::from(message.as_str()),
        (None, Mode::Agent) => Line::from("Ctrl-w N  normal mode · Ctrl-w d  leave").dim(),
        (None, Mode::Normal) => {
            Line::from("i  type to the agent · gt gT  tabs · :tabnew [folder] · :q").dim()
        }
    };
    frame.render_widget(line, area);
}

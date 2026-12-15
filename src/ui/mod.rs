//! Drawing the screen, and nothing else.

mod command_row;
mod tabs;
mod windows;

use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, Paragraph},
};

use crate::app::App;

/// The agent's screen, filling the window. With no agent, a box saying why
/// and what to press.
pub fn draw(frame: &mut Frame, app: &App, windows: usize) {
    let area = frame.area();
    if let Some(terminal) = app.session() {
        if let Some(cursor) = terminal.draw(frame.buffer_mut(), area) {
            frame.set_cursor_position(cursor);
        }
        return;
    }

    let up = app.started.elapsed().as_secs();
    let mut lines = vec![
        Line::from(app.message.as_deref().unwrap_or("no agent running")),
        Line::default(),
        Line::from(format!(
            "server {} · up {}m {:02}s · {windows} window(s)",
            std::process::id(),
            up / 60,
            up % 60
        ))
        .dim(),
    ];
    lines.extend(
        app.reports
            .iter()
            .map(|report| Line::from(format!("report: {report}")).dim()),
    );
    lines.push(Line::default());
    lines.push(Line::from("Enter start the agent · Ctrl-w d leave this window").dim());

    let height = lines.len() as u16 + 2;
    let [row] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    let [boxed] = Layout::horizontal([Constraint::Length(56)])
        .flex(Flex::Center)
        .areas(row);
    let block = Block::bordered()
        .title(" vilu2 ")
        .border_style(Style::new().fg(Color::Rgb(0x7a, 0xa2, 0xf7)));
    frame.render_widget(Paragraph::new(lines).block(block), boxed);
}

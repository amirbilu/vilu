//! Drawing the screen, and nothing else.

mod command_row;
mod tabs;
mod windows;

use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Rect},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, Paragraph},
};

use crate::app::{App, Mode, View};

const ACCENT: Color = Color::Rgb(0x7a, 0xa2, 0xf7);

/// What `client` sees: the tabs along the top, the agent of the one it
/// shows, and the command row at the bottom.
pub fn draw(frame: &mut Frame, app: &App, client: usize) {
    let Some(view) = app.view(client) else {
        return;
    };
    let [top, body, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());

    tabs::draw(frame, top, app, view);
    match view.tab.and_then(|id| app.tab(id)) {
        Some(tab) => {
            let cursor = tab.terminal.draw(frame.buffer_mut(), body);
            if let Some(cursor) = cursor
                && view.mode == Mode::Agent
                && view.command.is_none()
            {
                frame.set_cursor_position(cursor);
            }
        }
        None => empty(frame, body, view),
    }
    command_row::draw(frame, bottom, view);
}

/// With no tab to show: say why, and what to type.
fn empty(frame: &mut Frame, area: Rect, view: &View) {
    let lines = vec![
        Line::from(view.message.as_deref().unwrap_or("no agents running")),
        Line::default(),
        Line::from(":tabnew [folder]  start one").dim(),
        Line::from("Ctrl-w d          leave; the server keeps running").dim(),
    ];
    let height = lines.len() as u16 + 2;
    let [row] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    let [boxed] = Layout::horizontal([Constraint::Length(56)])
        .flex(Flex::Center)
        .areas(row);
    let block = Block::bordered()
        .title(" vilu2 ")
        .border_style(Style::new().fg(ACCENT));
    frame.render_widget(Paragraph::new(lines).block(block), boxed);
}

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

/// The placeholder screen, until the tabs, tree and changes are built.
pub fn draw(frame: &mut Frame, app: &App, windows: usize) {
    let area = frame.area();
    let up = app.started.elapsed().as_secs();
    let mut lines = vec![
        Line::from(format!(
            "server {} · up {}m {:02}s",
            std::process::id(),
            up / 60,
            up % 60
        )),
        Line::from(format!(
            "{windows} window(s) attached · this one {}×{}",
            area.width, area.height,
        )),
        Line::from(format!(
            "last key: {}",
            app.last_key.as_deref().unwrap_or("none")
        )),
        Line::default(),
    ];
    if app.reports.is_empty() {
        lines.push(Line::from("no reports from agents yet").dim());
    }
    lines.extend(
        app.reports
            .iter()
            .map(|report| Line::from(format!("report: {report}"))),
    );
    lines.push(Line::default());
    lines.push(Line::from("q leave this window · Q stop the server").dim());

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

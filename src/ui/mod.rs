//! Drawing the screen, and nothing else.

mod command_row;
mod popup;
mod tabs;

use ratatui::{
    Frame,
    layout::{Constraint, Flex, Layout, Position, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::Paragraph,
};

use crate::{
    app::{App, MAIN, Mode, Side, View},
    theme::{ACTIVE_TAB, BAR, DIVIDER, SELECTION},
};

const ACCENT: Color = Color::Rgb(0x7a, 0xa2, 0xf7);

/// What `client` sees: the tabs along the top, the agent of the one it
/// shows or a file or diff in its place, the side column, the statusline,
/// and the command line at the bottom.
pub fn draw(frame: &mut Frame, app: &App, client: usize) {
    let Some(view) = app.view(client) else {
        return;
    };
    let areas = view.areas();
    let tab = view.tab.and_then(|id| app.tab(id));

    tabs::draw(frame, areas.tabs, app, view);
    let mut cursor = None;
    match (view.buffer(tab, MAIN), tab) {
        (Some(buffer), _) => {
            let top = view.windows[MAIN].top;
            buffer.render(frame.buffer_mut(), areas.main, top);
            // The rows picked with `V`, behind their text.
            if let Some((first, last)) = view.selection() {
                for row in first.max(top)..=last {
                    let Some(y) = u16::try_from(row - top)
                        .ok()
                        .filter(|&y| y < areas.main.height)
                    else {
                        break;
                    };
                    let line = Rect::new(areas.main.x, areas.main.y + y, areas.main.width, 1);
                    frame
                        .buffer_mut()
                        .set_style(line, Style::new().bg(SELECTION));
                }
            }
        }
        (None, Some(tab)) => {
            let at = tab.terminal.draw(frame.buffer_mut(), areas.main);
            cursor = at.filter(|_| view.typing());
        }
        (None, None) => {
            let starts = crate::agents::installed(&app.config.agents);
            let without_hooks = (app.without_hooks)(&starts);
            empty(frame, areas.main, without_hooks.first());
        }
    }
    side(frame, &areas.side, areas.list, view, tab);

    // The cursor is the agent's while typing to it, and otherwise the
    // focused window's: in an empty main window, its top-left.
    let focused = &view.windows[view.focus];
    let reading = view.focus != MAIN || view.buffer(tab, MAIN).is_some();
    if view.mode == Mode::Normal || reading {
        cursor = match (reading, tab) {
            (false, None) => Some(Position::new(areas.main.x, areas.main.y)),
            (false, Some(_)) => None,
            (true, _) => window_cursor(focused),
        };
    }
    if let Some(cursor) = cursor {
        frame.set_cursor_position(cursor);
    }
    command_row::draw(frame, areas.bottom, app, view);
    command_row::command_line(frame, areas.command, view);
    // Names Tab goes through, above the command line, at the word they
    // complete, over the main window.
    if let Some(completion) = &view.completion {
        let column = completion.before.chars().count() as u16;
        let over = Rect::new(areas.command.x, 0, areas.command.width, areas.command.y);
        let x = areas.command.x + column;
        popup::draw(
            frame,
            over,
            x,
            areas.command.y,
            &completion.items,
            completion.at,
        );
    }
}

/// The side column: shaded like the tab row and the statusline, a blank
/// column on its left, its list, and under the list the command
/// that shows the other one.
fn side(frame: &mut Frame, column: &Rect, list: Rect, view: &View, tab: Option<&crate::app::Tab>) {
    if column.is_empty() {
        return;
    }
    let shaded = Rect::new(column.x - 1, column.y, column.width + 1, column.height);
    frame.buffer_mut().set_style(shaded, Style::new().bg(BAR));
    let Some(buffer) = view.buffer(tab, crate::app::SIDE) else {
        return;
    };
    let top = view.windows[crate::app::SIDE].top;
    buffer.render(frame.buffer_mut(), list, top);
    let other = match view.side {
        Side::Changes => "files",
        Side::Files => "changes",
    };
    let hint = Line::from(vec![
        Span::styled(":", Style::new().fg(ACTIVE_TAB)),
        Span::styled(other, Style::new().fg(DIVIDER)),
    ]);
    let rows = buffer.line_count().saturating_sub(top);
    let y = (list.y as usize + rows + 1).min(list.bottom() as usize) as u16;
    frame.buffer_mut().set_line(list.x, y, &hint, list.width);
}

/// Where a window's cursor is on screen, if it is in view.
fn window_cursor(window: &crate::vim::Window) -> Option<Position> {
    let line = window.row.checked_sub(window.top)?;
    let x = window.area.x.checked_add(u16::try_from(window.col).ok()?)?;
    let y = window.area.y.checked_add(u16::try_from(line).ok()?)?;
    let position = Position::new(x, y);
    window.area.contains(position).then_some(position)
}

/// With no tab to show, vim's start screen: a `~` on every line after the
/// first, and a few lines in the middle on what to type.
fn empty(frame: &mut Frame, area: Rect, without_hooks: Option<&(String, &'static str)>) {
    let tilde = Style::new().fg(ACCENT);
    for y in area.top() + 1..area.bottom() {
        frame.buffer_mut()[(area.x, y)]
            .set_symbol("~")
            .set_style(tilde);
    }

    let version = format!("version {}", env!("CARGO_PKG_VERSION"));
    let title = [
        "VILU - a vim-inspired agent multiplexer",
        "",
        &version,
        "agents keep running when you leave",
    ];
    let keys = [
        (":tabnew ", "<Tab>", "to pick an agent to start"),
        (":tabnew", "<Enter>", "to open a shell here"),
        (":agents", "<Enter>", "to list them all"),
        (":detach", "<Enter>", "to leave; the agents keep running"),
        (":help", "<Enter>", "for the keys and commands"),
        (":q", "<Enter>", "to quit"),
    ];
    let widest = keys
        .iter()
        .map(|(typed, enter, _)| typed.len() + enter.len())
        .max()
        .unwrap_or(0);
    let rows: Vec<Line> = keys
        .iter()
        .map(|(typed, enter, does)| {
            let pad = " ".repeat(widest - typed.len() - enter.len() + 2);
            Line::from(vec![
                Span::from("type  "),
                Span::from(*typed),
                Span::styled(*enter, tilde),
                Span::from(format!("{pad}{does}")),
            ])
        })
        .collect();
    let width = rows.iter().map(Line::width).max().unwrap_or(0) as u16;

    // Under them, for an agent whose hooks are not installed, how to.
    let note = without_hooks.map(|(name, word)| {
        Line::from(vec![
            Span::from(format!("so tabs say when {name} needs you, in a shell:  ")),
            Span::styled(format!("vilu hooks install {word}"), tilde),
        ])
        .centered()
    });
    let below = if note.is_some() { 2 } else { 0 };
    let height = (title.len() + 1 + rows.len()) as u16 + below;
    let [middle] = Layout::vertical([Constraint::Length(height)])
        .flex(Flex::Center)
        .areas(area);
    let [title_area, _, keys_area, _, note_area] = Layout::vertical([
        Constraint::Length(title.len() as u16),
        Constraint::Length(1),
        Constraint::Length(rows.len() as u16),
        Constraint::Length(below.saturating_sub(1)),
        Constraint::Length(below.min(1)),
    ])
    .areas(middle);
    if let Some(note) = note {
        // Clear of the `~` at the left.
        let [_, note_area] =
            Layout::horizontal([Constraint::Length(2), Constraint::Fill(1)]).areas(note_area);
        frame.render_widget(note, note_area);
    }
    let title: Vec<Line> = title
        .iter()
        .map(|line| Line::from(*line).centered())
        .collect();
    frame.render_widget(Paragraph::new(title), title_area);
    let [keys_area] = Layout::horizontal([Constraint::Length(width)])
        .flex(Flex::Center)
        .areas(keys_area);
    frame.render_widget(Paragraph::new(rows), keys_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn the_empty_screen_is_vims_start_screen() {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        let without_hooks = ("Claude".to_string(), "claude");
        terminal
            .draw(|frame| empty(frame, frame.area(), Some(&without_hooks)))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y: u16| -> String { (0..80).map(|x| buffer[(x, y)].symbol()).collect() };
        assert_eq!(row(0).trim(), "");
        assert!((1..20).all(|y| row(y).starts_with('~')));
        let text: Vec<String> = (0..20).map(row).collect();
        assert!(
            text.iter()
                .any(|row| row.contains("VILU - a vim-inspired agent multiplexer"))
        );
        assert!(
            text.iter()
                .any(|row| row.contains("type  :tabnew <Tab>   to pick an agent"))
        );
        assert!(text.iter().any(|row| {
            row.contains(
                "so tabs say when Claude needs you, in a shell:  vilu hooks install claude",
            )
        }));
    }
}

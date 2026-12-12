use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use crate::{
    app::{App, Side},
    theme::{ACTIVE_TAB, ADDED, BAR, CHANGES, DIVIDER, SELECTION, VISUAL},
    window::{MAIN, SIDE, TOP},
};

pub fn draw(frame: &mut Frame, app: &App) {
    for (at, window) in app.windows.iter().enumerate() {
        let Some(buffer) = app.shown(at).filter(|_| window.is_visible()) else {
            continue;
        };
        let (area, outer) = (window.area, window.outer);
        if at == SIDE {
            // The side column is shaded like the tab bar, with a thin line
            // down the blank column on its left.
            let column = Rect::new(outer.x - 1, outer.y, outer.width + 1, outer.height);
            frame.buffer_mut().set_style(column, Style::new().bg(BAR));
            for y in outer.top()..outer.bottom() {
                let style = Style::new().fg(DIVIDER);
                frame.buffer_mut().set_string(outer.x - 1, y, "│", style);
            }
            // Under the list, after a blank row, the command that shows the other
            // view; a list that fills the column leaves it the bottom row.
            let (key, name) = match app.side {
                Side::Changes => (":", "files"),
                Side::Files => (":", "changes"),
            };
            let hint = Line::from(vec![
                Span::styled(key, Style::new().fg(ACTIVE_TAB)),
                Span::styled(name, Style::new().fg(DIVIDER)),
            ]);
            let lines = buffer.line_count().saturating_sub(window.top);
            let y = (area.y as usize + lines + 1).min(area.bottom() as usize) as u16;
            frame.buffer_mut().set_line(area.x, y, &hint, area.width);
        }
        buffer.render(frame.buffer_mut(), area, window.top);
        // The rows selected, shaded across the window.
        if at == MAIN
            && let Some((first, last)) = app.selection()
        {
            for row in first.max(window.top)..=last.min(window.top + area.height as usize - 1) {
                let y = area.y + (row - window.top) as u16;
                let rect = Rect::new(area.x, y, area.width, 1);
                frame
                    .buffer_mut()
                    .set_style(rect, Style::new().bg(SELECTION));
            }
        }
        // The mode, at the far end of the tab row when the tabs leave it room;
        // before it, as vim's `showcmd` has it, a key waiting for the next.
        if at == TOP
            && let Some((mode, color)) = mode(app)
        {
            let tabs = Line::from(buffer.line_text(0)).width() as u16;
            let mark = app.pending_mark().unwrap_or_default();
            let width = (mode.len() + mark.len() + 1) as u16;
            if tabs + 2 + width <= area.width {
                let x = area.right() - width;
                let style = Style::new().fg(ACTIVE_TAB).bold();
                frame.buffer_mut().set_string(x, area.y, mark, style);
                let x = area.right() - mode.len() as u16;
                let style = Style::new().fg(BAR).bg(color).bold();
                frame.buffer_mut().set_string(x, area.y, mode, style);
            }
        }
    }

    // Messages borrow the bottom row of the screen.
    let area = frame.area();
    let bottom = Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1);
    if !app.message.is_empty() {
        frame.render_widget(Clear, bottom);
        frame.render_widget(Paragraph::new(app.message.as_str()), bottom);
    }

    // While a selection is being made, what can be done with it.
    if app.selection().is_some() && app.message.is_empty() {
        let width = app.windows[MAIN].area.width.min(bottom.width);
        let row = Rect { width, ..bottom };
        frame.render_widget(Clear, row);
        let hint = Line::from(vec![
            Span::styled("y ", Style::new().fg(ACTIVE_TAB)),
            Span::styled("yank, then ", Style::new().fg(DIVIDER)),
            Span::styled("p ", Style::new().fg(ACTIVE_TAB)),
            Span::styled("to the agent", Style::new().fg(DIVIDER)),
            Span::styled("  Esc ", Style::new().fg(ACTIVE_TAB)),
            Span::styled("stop", Style::new().fg(DIVIDER)),
        ]);
        frame.buffer_mut().set_line(row.x, row.y, &hint, width);
    }

    // A command is typed on that row too, and takes the cursor.
    let position = match &app.line {
        Some(text) => {
            frame.render_widget(Clear, bottom);
            frame.render_widget(Paragraph::new(format!(":{text}")), bottom);
            let typed = 1 + Line::from(text.as_str()).width() as u16;
            Some(Position::new(bottom.x + typed, bottom.y))
        }
        None => cursor(app),
    };
    if let Some(position) = position {
        frame.set_cursor_position(position);
    }
}

/// The mode, as vim names its own, in a color of its own: `AGENT` is its
/// `TERMINAL`, where keys go to the agent.
fn mode(app: &App) -> Option<(&'static str, Color)> {
    Some(match () {
        _ if app.line.is_some() => (" COMMAND ", CHANGES),
        _ if app.input_shell().is_some() => (" AGENT ", ADDED),
        _ if app.selection().is_some() => (" VISUAL LINE ", VISUAL),
        _ => (" NORMAL ", ACTIVE_TAB),
    })
}

/// Where the focused window's cursor is on screen, if it is in view.
fn cursor(app: &App) -> Option<Position> {
    let window = &app.windows[app.focus];
    let (row, col) = match app.input_shell() {
        // In Terminal mode the cursor is the terminal's own.
        Some(shell) => {
            let cursor = shell.cursor();
            cursor.visible.then_some((cursor.row, cursor.col))?
        }
        None => (window.row, window.col),
    };
    let line = row.checked_sub(window.top)?;
    let x = window.area.x.checked_add(u16::try_from(col).ok()?)?;
    let y = window.area.y.checked_add(u16::try_from(line).ok()?)?;
    let position = Position::new(x, y);
    window.area.contains(position).then_some(position)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{ESCAPE, tests::app};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};

    const OUTPUT: &str = "$ echo hi\r\nhi\r\n$ ";

    fn keys(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let (code, mods) = match c {
                '^' => (KeyCode::Char(ESCAPE), KeyModifiers::CONTROL),
                '\n' => (KeyCode::Enter, KeyModifiers::NONE),
                c => (KeyCode::Char(c), KeyModifiers::NONE),
            };
            app.on_key(KeyEvent::new(code, mods));
        }
    }

    /// The 80x5 screen: columns 0..48 of the rows below the top one are the
    /// main window, 48 is the divider and 49..80 the top four rows of the
    /// tree. The session tabs, on the top row above the main window, come last.
    fn render(app: &App) -> (Vec<String>, Vec<String>, String, Terminal<TestBackend>) {
        let mut terminal = Terminal::new(TestBackend::new(80, 5)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let rows = |from: u16, to: u16, lines: std::ops::Range<u16>| -> Vec<String> {
            lines
                .map(|y| {
                    let row: String = (from..to).map(|x| buffer[(x, y)].symbol()).collect();
                    row.trim_end().to_string()
                })
                .collect()
        };
        let tabs = rows(0, 48, 0..1).remove(0);
        (rows(0, 48, 1..5), rows(49, 80, 0..4), tabs, terminal)
    }

    #[test]
    fn draws_each_window_with_the_terminal_cursor() {
        let (shell, tree, tabs, mut terminal) = render(&app(OUTPUT));
        // While typing, vim's word for it ends the tab row.
        assert_eq!(tabs, format!(" 1 shell │{:>37}", " AGENT"));
        assert_eq!(shell, ["$ echo hi", "hi", "$", ""]);
        // The tree starts beside the tabs, inset by a cell on the left.
        assert_eq!(
            tree,
            [" /srv/project", " src/", "   main.rs", " Cargo.toml"]
        );
        terminal.backend_mut().assert_cursor_position((2, 3));
        let buffer = terminal.backend().buffer();
        // Under the tree, the key that shows the changes in its place.
        let hint: String = (49..80).map(|x| buffer[(x, 4)].symbol()).collect();
        assert_eq!(hint.trim_end(), " :changes");
        // A divider runs down the column between the main window and the tree.
        for y in 0..5 {
            assert_eq!(buffer[(48, y)].bg, BAR);
            assert_eq!(buffer[(79, y)].bg, BAR);
            // The main window is not shaded; the tab row above it is, and
            // the mode at its end is in a color of its own.
            assert_eq!(buffer[(30, y)].bg == BAR, y == 0);
            assert_eq!(buffer[(47, y)].bg == ADDED, y == 0);
            assert_eq!(
                (buffer[(48, y)].symbol(), buffer[(48, y)].fg),
                ("│", DIVIDER)
            );
        }
    }

    #[test]
    fn normal_mode_cursor_follows_the_focused_window() {
        let mut app = app(OUTPUT);
        keys(&mut app, "^Nk");
        let (shell, _, _, mut terminal) = render(&app);
        assert_eq!(shell, ["$ echo hi", "hi", "$", ""]);
        terminal.backend_mut().assert_cursor_position((0, 2));

        keys(&mut app, "^ljj$");
        let (_, _, _, mut terminal) = render(&app);
        terminal.backend_mut().assert_cursor_position((50 + 8, 2));
    }

    #[test]
    fn a_window_scrolls_its_buffer() {
        let mut app = app("a\r\nb\r\nc\r\nd\r\ne\r\nlast");
        assert_eq!(render(&app).0, ["c", "d", "e", "last"]);
        keys(&mut app, "^Ngg");
        assert_eq!(render(&app).0, ["a", "b", "c", "d"]);
    }

    #[test]
    fn the_bottom_row_shows_messages_and_the_tab_row_a_key_that_waits() {
        let mut app = app(OUTPUT);
        let bottom = |app: &App| -> String {
            let (_, _, _, terminal) = render(app);
            let buffer = terminal.backend().buffer();
            let row: String = (0..48).map(|x| buffer[(x, 4)].symbol()).collect();
            row.trim_end().to_string()
        };
        // `Ctrl-w` waits beside the mode, leaving the agent's last row be.
        keys(&mut app, "^");
        assert!(render(&app).2.ends_with("^W  AGENT"));
        assert_eq!(bottom(&app), "");
        keys(&mut app, "l");
        assert!(render(&app).2.ends_with(" NORMAL"));

        app.message = "Cannot open x".into();
        assert_eq!(bottom(&app), "Cannot open x");
    }

    #[test]
    fn the_tab_row_ends_with_the_mode() {
        let mut app = app(OUTPUT);
        let mode = |app: &App| {
            render(app)
                .2
                .rsplit("  ")
                .next()
                .unwrap()
                .trim()
                .to_string()
        };
        keys(&mut app, "^N");
        assert_eq!(mode(&app), "NORMAL");
        keys(&mut app, "V");
        assert_eq!(mode(&app), "VISUAL LINE");
        keys(&mut app, ":");
        assert_eq!(mode(&app), "COMMAND");
        // Esc gives up the command, then the selection; `i` types again.
        for _ in 0..2 {
            app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }
        keys(&mut app, "i");
        assert_eq!(mode(&app), "AGENT");
    }
}

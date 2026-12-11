use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};

use crate::{
    app::{App, PREFIX},
    buffer::Kind,
    theme::{ACTIVE_TAB, BAR, DIVIDER},
    window::Place,
};

pub fn draw(frame: &mut Frame, app: &App) {
    for window in app.windows.iter().filter(|window| window.is_visible()) {
        let (area, outer) = (window.area, window.outer);
        // The side column is shaded like the tab bar, with a thin line down
        // the blank column on its left.
        if window.place == Place::Side && outer.x > 0 {
            let column = Rect::new(outer.x - 1, outer.y, outer.width + 1, outer.height);
            frame.buffer_mut().set_style(column, Style::new().bg(BAR));
            for y in outer.top()..outer.bottom() {
                let style = Style::new().fg(DIVIDER);
                frame.buffer_mut().set_string(outer.x - 1, y, "│", style);
            }
        }
        // Under the side column's list, after a blank row, is the key that
        // shows its other face; a list that fills the column leaves it the
        // bottom row.
        let other = match app.buffers[window.buffer].kind {
            Kind::Changes(_) => Some(("f", " files")),
            Kind::Tree(_) => Some(("c", " changes")),
            _ => None,
        };
        if let (Place::Side, Some((key, name))) = (window.place, other)
            && area.bottom() < outer.bottom()
        {
            let hint = Line::from(vec![
                Span::styled(key, Style::new().fg(ACTIVE_TAB)),
                Span::styled(name, Style::new().fg(DIVIDER)),
            ]);
            let lines = app.buffers[window.buffer]
                .line_count()
                .saturating_sub(window.top);
            let y = (area.y as usize + lines + 1).min(area.bottom() as usize) as u16;
            frame.buffer_mut().set_line(area.x, y, &hint, area.width);
        }
        app.buffers[window.buffer].render(frame.buffer_mut(), area, window.top);
    }

    // Messages borrow the bottom row of the screen, and a mark in its corner
    // says the prefix key is waiting for the key after it.
    let area = frame.area();
    let bottom = Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1);
    if !app.message.is_empty() {
        frame.render_widget(Clear, bottom);
        frame.render_widget(Paragraph::new(app.message.as_str()), bottom);
    }

    if app.prefix_pending() {
        let mark = Style::new().fg(BAR).bg(ACTIVE_TAB).bold();
        let hint = format!(" ^{PREFIX} ");
        frame
            .buffer_mut()
            .set_stringn(bottom.x, bottom.y, hint, bottom.width as usize, mark);
    }

    if let Some(position) = cursor(app) {
        frame.set_cursor_position(position);
    }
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
    let position = Position::new(
        window.area.x.checked_add(u16::try_from(col).ok()?)?,
        window
            .area
            .y
            .checked_add(u16::try_from(row.checked_sub(window.top)?).ok()?)?,
    );
    window.area.contains(position).then_some(position)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::app;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};

    const OUTPUT: &str = "$ echo hi\r\nhi\r\n$ ";

    fn keys(app: &mut App, keys: &str) {
        for c in keys.chars() {
            let (code, mods) = match c {
                '^' => (KeyCode::Char(crate::app::PREFIX), KeyModifiers::CONTROL),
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
        assert_eq!(tabs, " 1 shell │ +");
        assert_eq!(shell, ["$ echo hi", "hi", "$", ""]);
        // The tree starts beside the tabs, inset by a cell on the left.
        assert_eq!(
            tree,
            [" /srv/project", " src/", "   main.rs", " Cargo.toml"]
        );
        terminal.backend_mut().assert_cursor_position((2, 3));
        // A divider runs down the column between the main window and the tree.
        let buffer = terminal.backend().buffer();
        // Under the tree, the key that shows the changes in its place.
        let hint: String = (49..80).map(|x| buffer[(x, 4)].symbol()).collect();
        assert_eq!(hint.trim_end(), " c changes");
        for y in 0..5 {
            assert_eq!(buffer[(48, y)].bg, BAR);
            assert_eq!(buffer[(79, y)].bg, BAR);
            // The main window is not shaded; the tab row above it is.
            assert_eq!(buffer[(47, y)].bg == BAR, y == 0);
            assert_eq!(
                (buffer[(48, y)].symbol(), buffer[(48, y)].fg),
                ("│", DIVIDER)
            );
        }
    }

    #[test]
    fn normal_mode_cursor_follows_the_focused_window() {
        let mut app = app(OUTPUT);
        keys(&mut app, "^[k");
        let (shell, _, _, mut terminal) = render(&app);
        assert_eq!(shell, ["$ echo hi", "hi", "$", ""]);
        terminal.backend_mut().assert_cursor_position((0, 2));

        keys(&mut app, "^ljj$");
        let (_, _, _, mut terminal) = render(&app);
        terminal.backend_mut().assert_cursor_position((50 + 8, 2));

        // In the tab row the cursor sits on a tab.
        keys(&mut app, "^h^k$");
        let (_, _, _, mut terminal) = render(&app);
        terminal.backend_mut().assert_cursor_position((11, 0));
    }

    #[test]
    fn a_window_scrolls_its_buffer() {
        let mut app = app("a\r\nb\r\nc\r\nd\r\ne\r\nlast");
        assert_eq!(render(&app).0, ["c", "d", "e", "last"]);
        keys(&mut app, "^[gg");
        assert_eq!(render(&app).0, ["a", "b", "c", "d"]);
    }

    #[test]
    fn the_bottom_row_shows_messages_and_a_mark_while_the_prefix_waits() {
        let mut app = app(OUTPUT);
        let bottom = |app: &App| -> String {
            let (_, _, _, terminal) = render(app);
            let buffer = terminal.backend().buffer();
            let row: String = (0..48).map(|x| buffer[(x, 4)].symbol()).collect();
            row.trim_end().to_string()
        };
        assert_eq!(bottom(&app), "");
        keys(&mut app, "^");
        assert_eq!(bottom(&app), " ^b");
        keys(&mut app, "l");
        assert_eq!(bottom(&app), "");

        app.message = "Cannot open x".into();
        assert_eq!(bottom(&app), "Cannot open x");
    }
}

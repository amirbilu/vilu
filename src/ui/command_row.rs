//! The statusline under the main window, drawn as the tab row is: labels on
//! the tab row's grey kept apart by blanks, with the mode as a bold block
//! at the left end as the current tab is. Under it, across, the command
//! line: the `:` command being typed, or a message, as in vim.

use std::path::Path;

use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Style, Stylize},
    text::{Line, Span},
};

use crate::{
    app::{App, MAIN, Shown, View},
    config,
    theme::{ACTIVE_TAB, ADDED, BAR, CHANGES, DELETED, DIVIDER, INACTIVE_TAB, VISUAL},
    tree::icons_enabled,
};

/// The command being typed, with the cursor at its end, or else a message
/// until the next key.
pub fn command_line(frame: &mut Frame, area: Rect, view: &View) {
    if let Some(command) = &view.command {
        frame.render_widget(Line::from(command.as_str()), area);
        let x = area.x + command.chars().count() as u16;
        frame.set_cursor_position(Position::new(x.min(area.right().saturating_sub(1)), area.y));
    } else if let Some(message) = &view.message {
        frame.render_widget(Line::from(message.as_str()), area);
    }
}

pub fn draw(frame: &mut Frame, area: Rect, app: &App, view: &View) {
    frame.buffer_mut().set_style(area, Style::new().bg(BAR));
    // While Tab goes through names, they have the statusline, as vim's
    // wildmenu: the one put in stands out.
    if let Some(wild) = &view.wild {
        let names = wild
            .names
            .iter()
            .enumerate()
            .map(|(at, name)| match at == wild.at {
                true => Span::styled(
                    format!(" {name} "),
                    Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
                ),
                false => Span::styled(format!(" {name} "), Style::new().fg(INACTIVE_TAB).bg(BAR)),
            });
        frame.render_widget(Line::from(names.collect::<Vec<_>>()), area);
        return;
    }
    let tab = view
        .tab
        .and_then(|id| app.tabs.iter().find(|tab| tab.id == id));
    let (mode, color) = match (view.typing(), view.visual) {
        (true, _) => ("TERMINAL", ADDED),
        (false, Some(_)) => ("VISUAL LINE", VISUAL),
        (false, None) => ("NORMAL", ACTIVE_TAB),
    };
    let on = |fg: Color| Style::new().fg(fg).bg(BAR);
    let block = Style::new().fg(BAR).bg(color).bold();

    // The mode, then the branch and how much changed, then what is shown.
    let mut left = vec![Span::styled(format!(" {mode} "), block)];
    if let Some(git) = tab.and_then(|tab| tab.changes.git.as_ref()) {
        let icon = if icons_enabled() { "\u{e0a0} " } else { "" };
        left.push(Span::styled(
            format!(" {icon}{} ", git.branch),
            on(INACTIVE_TAB),
        ));
        let count = |status: &[char]| {
            git.files
                .iter()
                .filter(|f| status.contains(&f.status))
                .count()
        };
        let counts = [
            ("+", count(&['A', '?']), ADDED),
            ("~", count(&['M', 'R', 'T']), CHANGES),
            ("-", count(&['D']), DELETED),
        ];
        for (sign, n, fg) in counts.into_iter().filter(|(_, n, _)| *n > 0) {
            left.push(Span::styled(format!("{sign}{n} "), on(fg)));
        }
    }
    let name = match &view.shown {
        Some(shown) => {
            let cwd = tab.map_or(Path::new(""), |tab| tab.cwd.as_path());
            let path = match shown {
                Shown::File(file) => file.path().strip_prefix(cwd).unwrap_or(file.path()),
                Shown::Diff(diff, _) => Path::new(&diff.file.path),
                Shown::Agents(_) => Path::new("agents"),
            };
            path.display().to_string()
        }
        None => tab.map_or(String::new(), |tab| tab.name.clone()),
    };
    left.push(Span::styled(format!(" {name} "), on(INACTIVE_TAB)));

    // How far down, then where the cursor is, or which tab this is, as a
    // block like the mode's.
    let focused = view.buffer(tab, view.focus).map(|buffer| {
        let window = &view.windows[view.focus];
        let shown = window.area.height as usize;
        let lines = buffer.line_count();
        let place = match () {
            _ if lines <= shown => "All".to_string(),
            _ if window.top == 0 => "Top".to_string(),
            _ if window.top + shown >= lines => "Bot".to_string(),
            _ => format!("{}%", window.top * 100 / (lines - shown)),
        };
        (place, format!("{}:{}", window.row + 1, window.col + 1))
    });
    let index = tab.and_then(|tab| app.tabs.iter().position(|t| t.id == tab.id));
    let mut right = Vec::new();
    let end = match &focused {
        Some((place, at)) => {
            right.push(Span::styled(format!(" {place} "), on(INACTIVE_TAB)));
            at.clone()
        }
        None => format!("{}/{}", index.map_or(0, |at| at + 1), app.tabs.len()),
    };
    right.push(Span::styled(format!(" {end} "), block));

    // The key typed so far, or the keys most likely wanted next.
    // The count and key typed so far, as vim's showcmd has them.
    let window = config::mark(&app.config.window_key);
    let count = match view.count {
        0 => String::new(),
        n => n.to_string(),
    };
    let typed: String = view.pending.iter().map(config::mark).collect();
    let next = match format!("{count}{typed}") {
        typed if typed.is_empty() => hint(view, focused.is_some(), &window),
        typed => vec![Span::styled(format!("{typed} "), on(CHANGES).bold())],
    };
    let width = |spans: &[Span]| spans.iter().map(Span::width).sum::<usize>();
    if width(&left) + width(&next) + width(&right) + 2 <= area.width as usize {
        right.splice(0..0, next);
    }

    let buf = frame.buffer_mut();
    let right_width = width(&right) as u16;
    let x = area.right().saturating_sub(right_width).max(area.x);
    buf.set_line(area.x, area.y, &Line::from(left), x - area.x);
    buf.set_line(x, area.y, &Line::from(right), right_width);
}

/// The keys most likely wanted next: each key in the tabs' blue, what it
/// does in grey.
/// In TERMINAL mode, `^W` is the window key the config gives.
fn hint(view: &View, reading: bool, window: &str) -> Vec<Span<'static>> {
    let pairs: &[(&str, &str)] = match (view.typing(), view.focus) {
        (true, _) => &[("^W N", "normal"), ("^W l", "files")],
        (false, MAIN) if view.visual.is_some() => &[("y", "yank"), ("Esc", "stop")],
        (false, MAIN) if matches!(view.shown, Some(Shown::Agents(_))) => {
            &[("Enter", "go"), ("]w", "next waiting"), ("^O", "back")]
        }
        (false, MAIN) if view.shown.is_some() => {
            &[("V", "pick"), ("p", "put"), ("]c", "next"), ("^O", "back")]
        }
        (false, MAIN) => &[("i", "type"), ("]w", "who waits"), ("gt gT", "tabs")],
        _ if reading => &[("Enter", "open"), ("^W h", "back"), ("^W c", "close")],
        _ => &[],
    };
    let mut spans = Vec::new();
    for (at, (key, does)) in pairs.iter().enumerate() {
        if at > 0 {
            spans.push(" · ".fg(DIVIDER).bg(BAR));
        }
        let key = match view.typing() {
            true => key.replace("^W", window),
            false => key.to_string(),
        };
        spans.push(key.fg(ACTIVE_TAB).bg(BAR));
        spans.push(format!(" {does}").fg(INACTIVE_TAB).bg(BAR));
    }
    spans.push(" ".bg(BAR));
    spans
}

//! `:agents`: every tab, what its agent is doing, since when, and what it
//! said, as a buffer in the main window. Taken again while it is shown.

use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{
    app::{State, Tab},
    theme::{ACTIVE_TAB, CHANGES, DIVIDER, INACTIVE_TAB},
};

/// Longest a tab's name is shown, as on the tab row.
const NAME: usize = 24;

pub struct Agents {
    rows: Vec<Row>,
}

struct Row {
    tab: usize,
    number: usize,
    name: String,
    /// "working", "waiting", "done" or nothing, and for how long.
    state: &'static str,
    since: String,
    said: String,
}

impl Agents {
    /// The list as the tabs are now.
    pub fn of(tabs: &[Tab]) -> Agents {
        let now = Instant::now();
        let rows = tabs.iter().enumerate().map(|(at, tab)| {
            let state = state(tab);
            let since = match (state, tab.since) {
                ("", _) | (_, None) => String::new(),
                (_, Some(since)) => age(now.saturating_duration_since(since)),
            };
            Row {
                tab: tab.id,
                number: at + 1,
                name: tab.name.chars().take(NAME).collect(),
                state,
                since,
                said: tab.said.clone().unwrap_or_default(),
            }
        });
        Agents {
            rows: rows.collect(),
        }
    }

    /// The tab on a row, which follows the heading.
    pub fn tab(&self, row: usize) -> Option<usize> {
        Some(self.rows.get(row.checked_sub(1)?)?.tab)
    }

    /// The row of tab `id`.
    pub fn row_of(&self, id: usize) -> usize {
        self.rows
            .iter()
            .position(|row| row.tab == id)
            .map_or(0, |at| at + 1)
    }

    pub fn line_count(&self) -> usize {
        1 + self.rows.len()
    }

    pub fn line_text(&self, row: usize) -> String {
        if row == 0 {
            return "agents".into();
        }
        let Some(row) = self.rows.get(row - 1) else {
            return String::new();
        };
        self.pieces(row).concat().trim_end().to_string()
    }

    /// A row in columns, the names as wide as the widest.
    fn pieces(&self, row: &Row) -> [String; 4] {
        let width = self.rows.iter().map(|row| row.name.chars().count()).max();
        let width = width.unwrap_or(0);
        [
            format!("{:>2} {:<width$}  ", row.number, row.name),
            format!("{:<7} ", row.state),
            format!("{:>4}  ", row.since),
            row.said.clone(),
        ]
    }

    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        for (y, at) in (0..area.height).zip(top..self.line_count()) {
            let line = match at.checked_sub(1).and_then(|at| self.rows.get(at)) {
                None => Line::styled(self.line_text(at), bold),
                Some(row) => {
                    let color = match row.state {
                        "working" => ACTIVE_TAB,
                        "" => INACTIVE_TAB,
                        _ => CHANGES,
                    };
                    let [tab, state, since, said] = self.pieces(row);
                    Line::from(vec![
                        Span::raw(tab),
                        Span::styled(state, bold.fg(color)),
                        Span::styled(since, Style::new().fg(DIVIDER)),
                        Span::raw(said),
                    ])
                }
            };
            buf.set_line(area.x, area.y + y, &line, area.width);
        }
    }
}

/// What a tab's agent is doing, in a word: done is a finish not yet seen.
pub fn state(tab: &Tab) -> &'static str {
    match tab.state {
        Some(State::Working) => "working",
        Some(State::Waiting) => "waiting",
        _ if tab.rang => "done",
        _ => "",
    }
}

/// How long, in the one unit that says it best.
pub fn age(time: Duration) -> String {
    match time.as_secs() {
        secs @ 0..60 => format!("{secs}s"),
        secs @ 60..3600 => format!("{}m", secs / 60),
        secs @ 3600..86400 => format!("{}h", secs / 3600),
        secs => format!("{}d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_is_said_in_one_unit() {
        let age = |secs| age(Duration::from_secs(secs));
        assert_eq!(
            [age(5), age(125), age(7300), age(200_000)],
            ["5s", "2m", "2h", "2d"]
        );
    }
}

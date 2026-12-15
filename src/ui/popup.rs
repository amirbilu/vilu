//! A popup menu, as Neovim's: a column of names, each with a few words
//! beside it, the one chosen picked out. It opens above a row, at the
//! column where the word it completes starts, inside the area it is given.

use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};

use crate::{
    complete::Item,
    theme::{ACTIVE_TAB, BAR, DIVIDER, INACTIVE_TAB},
};

/// Most rows a popup has; more names scroll.
const HEIGHT: usize = 10;

/// Draw `items` above row `y` of `area`, starting at column `x`, with
/// `chosen` picked out.
pub fn draw(frame: &mut Frame, area: Rect, x: u16, y: u16, items: &[Item], chosen: usize) {
    let room = y.saturating_sub(area.y) as usize;
    let height = items.len().min(HEIGHT).min(room);
    if height == 0 {
        return;
    }
    // The chosen name stays in sight.
    let first = chosen.saturating_sub(height - 1);
    let word = items
        .iter()
        .map(|item| item.word.chars().count())
        .max()
        .unwrap_or(0);
    let info = items
        .iter()
        .map(|item| item.info.chars().count())
        .max()
        .unwrap_or(0);
    let width = (1 + word + 2 + info + 1).min(area.width as usize) as u16;
    // Moved left, if it would run off the area's right side.
    let x = x.min(area.right().saturating_sub(width)).max(area.x);
    let top = y - height as u16;
    for (row, (at, item)) in items
        .iter()
        .enumerate()
        .skip(first)
        .take(height)
        .enumerate()
    {
        let (name, rest) = match at == chosen {
            true => (
                Style::new().fg(BAR).bg(ACTIVE_TAB).bold(),
                Style::new().fg(BAR).bg(ACTIVE_TAB),
            ),
            false => (
                Style::new().fg(INACTIVE_TAB).bg(BAR),
                Style::new().fg(DIVIDER).bg(BAR),
            ),
        };
        let line = Line::from(vec![
            Span::styled(format!(" {:<word$}  ", item.word), name),
            Span::styled(format!("{:<info$} ", item.info), rest),
        ]);
        let row = Rect::new(x, top + row as u16, width, 1);
        frame.buffer_mut().set_style(row, rest);
        frame.render_widget(line, row);
    }
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};

    use super::*;

    fn items(count: usize) -> Vec<Item> {
        (0..count)
            .map(|at| Item {
                word: format!("name{at}"),
                info: "does".into(),
            })
            .collect()
    }

    fn drawn(items: &[Item], chosen: usize) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(30, 8)).unwrap();
        terminal
            .draw(|frame| draw(frame, Rect::new(0, 0, 30, 8), 3, 7, items, chosen))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..8)
            .map(|y| (0..30).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    #[test]
    fn a_popup_opens_above_the_row_at_the_word() {
        let rows = drawn(&items(2), 1);
        assert_eq!(rows[5], "    name0  does               ");
        assert_eq!(rows[6], "    name1  does               ");
        assert!(rows[4].trim().is_empty() && rows[7].trim().is_empty());
    }

    #[test]
    fn a_long_popup_scrolls_to_keep_the_chosen_name_in_sight() {
        let rows = drawn(&items(12), 11);
        assert!(rows[0].contains("name5") && rows[6].contains("name11"));
    }
}

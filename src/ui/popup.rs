//! A popup menu, as Neovim's: a column of names, each with a few words
//! beside it, the one chosen picked out, in a thin border that touches it. It opens above a
//! row, its names in line with the word they complete, inside the area it
//! is given.

use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    symbols::border,
    text::{Line, Span},
    widgets::{Block, Clear},
};

use crate::{
    complete::Item,
    theme::{ACTIVE_TAB, BAR, DIVIDER, INACTIVE_TAB},
};

/// A thin line on the side of each border cell next to the names, so it
/// touches them: a box-drawing line, in the middle of its cell, leaves half
/// a cell between. No one character joins two such sides, so the corners
/// are left blank.
const HUGGING: border::Set = border::Set {
    top_left: " ",
    top_right: " ",
    bottom_left: " ",
    bottom_right: " ",
    vertical_left: "▕",
    vertical_right: "▏",
    horizontal_top: "▁",
    horizontal_bottom: "▔",
};

/// Most rows a popup has; more names scroll.
const HEIGHT: usize = 10;

/// Draw `items` above row `y` of `area`, starting at column `x`, with
/// `chosen` picked out.
pub fn draw(frame: &mut Frame, area: Rect, x: u16, y: u16, items: &[Item], chosen: usize) {
    // The border takes a row above and below, and a column either side.
    let room = (y.saturating_sub(area.y) as usize).saturating_sub(2);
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
    let width = (1 + word + 2 + info + 1 + 1).min(area.width as usize) as u16;
    // The border left of the word, moved left if it would run off the
    // area's right side.
    let x = x
        .saturating_sub(1)
        .min(area.right().saturating_sub(width))
        .max(area.x);
    let outer = Rect::new(x, y - height as u16 - 2, width, height as u16 + 2);
    // On the window's own background, round the grey.
    let thin = Style::new().fg(DIVIDER);
    frame.render_widget(Clear, outer);
    frame.render_widget(
        Block::bordered().border_set(HUGGING).border_style(thin),
        outer,
    );
    let (x, top, width) = (x + 1, outer.y + 1, width - 2);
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
            Span::styled(format!("{:<word$}  ", item.word), name),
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
        assert_eq!(rows[3], "   ▁▁▁▁▁▁▁▁▁▁▁▁               ");
        assert_eq!(rows[4], "  ▕name0  does ▏              ");
        assert_eq!(rows[5], "  ▕name1  does ▏              ");
        assert_eq!(rows[6], "   ▔▔▔▔▔▔▔▔▔▔▔▔               ");
        assert!(rows[2].trim().is_empty() && rows[7].trim().is_empty());
        // The border is on the background; the names are on the grey.
        let mut terminal = Terminal::new(TestBackend::new(30, 8)).unwrap();
        terminal
            .draw(|frame| draw(frame, Rect::new(0, 0, 30, 8), 3, 7, &items(2), 1))
            .unwrap();
        let buffer = terminal.backend().buffer();
        assert_eq!(buffer[(2, 4)].bg, ratatui::style::Color::Reset);
        assert_eq!(buffer[(3, 4)].bg, BAR);
    }

    #[test]
    fn a_long_popup_scrolls_to_keep_the_chosen_name_in_sight() {
        let rows = drawn(&items(12), 11);
        assert!(rows[1].contains("name7") && rows[5].contains("name11"));
    }
}

//! One file's changes, for reading: the original beside the file as it is
//! now, lined up row by row.

use std::hash::{DefaultHasher, Hash, Hasher};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};

use crate::{
    git::Change,
    highlight::{Colored, highlight},
    theme::{ADDED_LINE, BAR, DIVIDER, REMOVED_LINE},
};

/// A line of one version of the file: its number and its text.
type Side = Option<(usize, String)>;

#[derive(Debug, PartialEq)]
enum Row {
    /// The original's line on the left, the current one on the right. A
    /// line only one of them has leaves the other side empty.
    Lines {
        left: Side,
        right: Side,
        changed: bool,
    },
    /// Something git says that is not a line of the file.
    Note(String),
}

pub struct Diff {
    /// The file the rows are about.
    pub file: Change,
    rows: Vec<Row>,
    /// The syntax colors of each row's left and right text, when the kind
    /// of file is known and they have been worked out.
    colors: Vec<[Option<Colored>; 2]>,
    /// Tells one diff's lines from another's; 0 before the colors are in.
    pub stamp: u64,
}

/// A number that differs for different lines of a diff, and is never 0.
pub fn stamp(lines: &[String]) -> u64 {
    let mut hasher = DefaultHasher::new();
    lines.hash(&mut hasher);
    hasher.finish() | 1
}

impl Diff {
    /// From the lines of a unified diff that covers the whole file, without
    /// syntax colors, which take a while to work out.
    pub fn new(file: Change, lines: Vec<String>) -> Diff {
        Diff {
            file,
            rows: pair(&lines),
            colors: Vec::new(),
            stamp: 0,
        }
    }

    /// The same with syntax colors, each side colored as a whole file.
    pub fn highlighted(file: Change, lines: Vec<String>) -> Diff {
        let mut diff = Diff::new(file, lines.clone());
        diff.stamp = stamp(&lines);
        let side = |pick: fn(&Row) -> Option<&str>| -> Vec<Option<Colored>> {
            let texts: Vec<&str> = diff.rows.iter().filter_map(pick).collect();
            let mut colored = highlight(&diff.file.path, &texts).map(Vec::into_iter);
            let mut next = || colored.as_mut()?.next();
            let rows = diff.rows.iter();
            rows.map(|row| pick(row).and_then(|_| next())).collect()
        };
        let left = side(|row| match row {
            Row::Lines {
                left: Some((_, text)),
                ..
            } => Some(text),
            _ => None,
        });
        let right = side(|row| match row {
            Row::Lines {
                right: Some((_, text)),
                ..
            } => Some(text),
            _ => None,
        });
        diff.colors = left.into_iter().zip(right).map(|(l, r)| [l, r]).collect();
        diff
    }

    /// The first row with a change on it, where reading starts.
    pub fn first_change(&self) -> usize {
        let changed = |row: &Row| matches!(row, Row::Lines { changed: true, .. });
        self.rows.iter().position(changed).map_or(0, |row| row + 1)
    }

    /// The file's name on the first row, then one row per pair of lines.
    pub fn line_count(&self) -> usize {
        1 + self.rows.len()
    }

    /// The cursor only marks a row here, so rows under the name have no text
    /// of their own for it to move along.
    pub fn line_text(&self, row: usize) -> String {
        match row {
            0 => format!("{} {}", self.file.status, self.file.path),
            _ => String::new(),
        }
    }

    /// Paint rows `top..` into `area`, the original in the left half.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let number = |side: &Side| side.as_ref().map_or(0, |(number, _)| *number);
        let last = self.rows.iter().rev().find_map(|row| match row {
            Row::Lines { left, right, .. } => Some(number(left).max(number(right))),
            Row::Note(_) => None,
        });
        // Room for the longest line number and a blank after it.
        let gutter = last.unwrap_or(0).to_string().len().max(3) as u16 + 1;
        let half = area.width.saturating_sub(1) / 2;
        let middle = area.x + half;

        for y in 0..area.height {
            let row = top + y as usize;
            if row >= self.line_count() {
                break;
            }
            let y = area.y + y;
            let lines = match row.checked_sub(1).map(|row| &self.rows[row]) {
                None => {
                    let bold = Style::new().add_modifier(Modifier::BOLD);
                    buf.set_stringn(area.x, y, self.line_text(0), area.width as usize, bold);
                    continue;
                }
                Some(Row::Note(note)) => {
                    buf.set_stringn(area.x, y, note, area.width as usize, Style::new());
                    continue;
                }
                Some(Row::Lines {
                    left,
                    right,
                    changed,
                }) => [
                    (area.x, left, changed.then_some(REMOVED_LINE), 0),
                    (middle + 1, right, changed.then_some(ADDED_LINE), 1),
                ],
            };
            buf.set_string(middle, y, "│", Style::new().fg(DIVIDER));
            for (x, side, tint, which) in lines {
                let Some((number, text)) = side else {
                    // The other version has a line here that this one lacks.
                    buf.set_style(Rect::new(x, y, half, 1), Style::new().bg(BAR));
                    continue;
                };
                if let Some(tint) = tint {
                    buf.set_style(Rect::new(x, y, half, 1), Style::new().bg(tint));
                }
                let width = gutter.min(half) as usize;
                let number = format!("{number:>w$} ", w = width.saturating_sub(1));
                buf.set_stringn(x, y, number, width, Style::new().fg(DIVIDER));
                let end = x + half;
                let colors = self.colors.get(row - 1);
                let colors = colors.and_then(|sides| sides[which].as_ref());
                let plain = [(Color::Reset, text.clone())];
                let mut x = x + gutter;
                for (color, piece) in colors.map_or(&plain[..], Vec::as_slice) {
                    let room = end.saturating_sub(x) as usize;
                    (x, _) = buf.set_stringn(x, y, piece, room, Style::new().fg(*color));
                }
            }
        }
    }
}

/// Line up the lines of a unified diff: a run of removed lines sits beside
/// the added lines that replaced it, and unchanged lines sit beside themselves.
fn pair(lines: &[String]) -> Vec<Row> {
    // Tabs are widened so that a column of text is a column on screen.
    let widen = |text: &str| text.replace('\t', "    ");
    let (mut old, mut new) = (1, 1);
    let (mut removed, mut added): (Vec<Side>, Vec<Side>) = (Vec::new(), Vec::new());
    let mut rows = Vec::new();
    let flush = |rows: &mut Vec<Row>, removed: &mut Vec<Side>, added: &mut Vec<Side>| {
        let (mut left, mut right) = (removed.drain(..), added.drain(..));
        loop {
            let row = match (left.next(), right.next()) {
                (None, None) => break,
                (left, right) => (left.flatten(), right.flatten()),
            };
            rows.push(Row::Lines {
                left: row.0,
                right: row.1,
                changed: true,
            });
        }
    };

    for line in lines {
        let rest = line.get(1..).unwrap_or_default();
        match line.chars().next() {
            Some('-') => {
                // Removed lines after added ones begin another change.
                if !added.is_empty() {
                    flush(&mut rows, &mut removed, &mut added);
                }
                removed.push(Some((old, widen(rest))));
                old += 1;
            }
            Some('+') => {
                added.push(Some((new, widen(rest))));
                new += 1;
            }
            // "\ No newline at end of file" is not a line of the file.
            Some('\\') => {}
            start => {
                flush(&mut rows, &mut removed, &mut added);
                match start {
                    Some('@') => {
                        if let Some((from, to)) = hunk_start(line) {
                            (old, new) = (from, to);
                        }
                    }
                    Some(' ') | None => {
                        rows.push(Row::Lines {
                            left: Some((old, widen(rest))),
                            right: Some((new, widen(rest))),
                            changed: false,
                        });
                        (old, new) = (old + 1, new + 1);
                    }
                    Some(_) => rows.push(Row::Note(line.clone())),
                }
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
}

/// The first line numbers in `@@ -12,5 +14,6 @@`: 12 and 14. A side with no
/// lines is given as line 0, and its numbering starts at 1 all the same.
fn hunk_start(header: &str) -> Option<(usize, usize)> {
    let mut parts = header.split(' ').skip(1);
    let mut start = |sign: char| -> Option<usize> {
        let range = parts.next()?.strip_prefix(sign)?;
        let line: usize = range.split(',').next()?.parse().ok()?;
        Some(line.max(1))
    };
    Some((start('-')?, start('+')?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.lines().map(String::from).collect()
    }

    fn side(number: usize, text: &str) -> Side {
        Some((number, text.into()))
    }

    #[test]
    fn changed_lines_sit_beside_what_they_replaced() {
        let diff =
            "@@ -4,4 +4,5 @@\n same\n-old\n-gone\n+new\n+\tmore\n+extra\n end\n\\ No newline";
        let row = |left, right, changed| Row::Lines {
            left,
            right,
            changed,
        };
        assert_eq!(
            pair(&lines(diff)),
            [
                row(side(4, "same"), side(4, "same"), false),
                row(side(5, "old"), side(5, "new"), true),
                row(side(6, "gone"), side(6, "    more"), true),
                row(None, side(7, "extra"), true),
                row(side(7, "end"), side(8, "end"), false),
            ]
        );
        // A new file has nothing on the left; a note is kept as it is.
        let new = pair(&lines("@@ -0,0 +1 @@\n+first"));
        assert_eq!(new, [row(None, side(1, "first"), true)]);
        let note = pair(&lines("Binary files a/x and b/x differ"));
        assert_eq!(note, [Row::Note("Binary files a/x and b/x differ".into())]);
    }

    #[test]
    fn the_file_is_named_above_its_rows_and_reading_starts_at_a_change() {
        let file = Change {
            status: 'M',
            path: "src/app.rs".into(),
        };
        let diff = Diff::new(file, lines("@@ -1,2 +1,2 @@\n same\n-old\n+new"));
        assert_eq!(diff.line_count(), 3);
        assert_eq!(diff.line_text(0), "M src/app.rs");
        assert_eq!(diff.first_change(), 2);
        assert_eq!(diff.stamp, 0);
        let empty = Diff::new(diff.file.clone(), vec![]);
        assert_eq!((empty.line_count(), empty.first_change()), (1, 0));

        // With colors, each side's text is still all there, piece by piece.
        let text = lines("@@ -1,2 +1,2 @@\n fn main() {}\n-// old\n+// new");
        let colored = Diff::highlighted(diff.file.clone(), text.clone());
        assert_eq!(colored.stamp, stamp(&text));
        let joined = |side: &Option<Colored>| -> String {
            let pieces = side.as_ref().unwrap().iter();
            pieces.map(|(_, text)| text.as_str()).collect()
        };
        assert_eq!(joined(&colored.colors[0][0]), "fn main() {}");
        assert_eq!(joined(&colored.colors[1][0]), "// old");
        assert_eq!(joined(&colored.colors[1][1]), "// new");
    }
}

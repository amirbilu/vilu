//! One file's changes, for reading: the original beside the file as it is
//! now, lined up row by row.

use std::hash::{DefaultHasher, Hash, Hasher};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

use crate::{
    git::Change,
    highlight::{Colored, highlight, paint},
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
    /// How many columns of the text are off the left edge, to read the end
    /// of lines too long for their half.
    pub shift: usize,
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
            shift: 0,
        }
    }

    /// The same with syntax colors, each side colored as a whole file.
    pub fn highlighted(file: Change, lines: Vec<String>) -> Diff {
        let mut diff = Diff::new(file, lines.clone());
        diff.stamp = stamp(&lines);
        let side = |right_side: bool| -> Vec<Option<Colored>> {
            let rows = diff.rows.iter();
            let texts: Vec<&str> = rows.filter_map(|row| text(row, right_side)).collect();
            let mut colored = highlight(&diff.file.path, &texts).map(Vec::into_iter);
            let mut next = || colored.as_mut()?.next();
            let rows = diff.rows.iter();
            rows.map(|row| text(row, right_side).and_then(|_| next()))
                .collect()
        };
        let (left, right) = (side(false), side(true));
        diff.colors = left.into_iter().zip(right).map(|(l, r)| [l, r]).collect();
        diff
    }

    /// The first row with a change on it, where reading starts.
    pub fn first_change(&self) -> usize {
        self.hunk(0, true).unwrap_or(0)
    }

    /// The row where the next run of changes after `row` begins, or going
    /// back, the last one before it.
    pub fn hunk(&self, row: usize, forward: bool) -> Option<usize> {
        let changed = |at: usize| {
            let row = at.checked_sub(1).and_then(|at| self.rows.get(at));
            matches!(row, Some(Row::Lines { changed: true, .. }))
        };
        let begins = |at: &usize| changed(*at) && !changed(*at - 1);
        match forward {
            true => (row + 1..self.line_count()).find(begins),
            false => (1..row).rev().find(begins),
        }
    }

    /// The row that has a line of the file as it is now, or the one after
    /// where it would be.
    pub fn row_of(&self, line: usize) -> usize {
        let from = |row: &Row| matches!(row, Row::Lines { right: Some((number, _)), .. } if *number >= line);
        self.rows
            .iter()
            .position(from)
            .map_or(usize::MAX, |row| row + 1)
    }

    /// The pairs of lines on rows `first..=last`, leaving out the name.
    fn pairs(&self, first: usize, last: usize) -> impl Iterator<Item = (&Side, &Side)> {
        (first.max(1)..=last).filter_map(|row| match self.rows.get(row - 1)? {
            Row::Lines { left, right, .. } => Some((left, right)),
            Row::Note(_) => None,
        })
    }

    /// The first and last line of the file as it is now on rows
    /// `first..=last`; nothing when those rows only have lines it lost.
    pub fn lines_now(&self, first: usize, last: usize) -> Option<(usize, usize)> {
        let mut numbers = self
            .pairs(first, last)
            .filter_map(|(_, right)| right.as_ref());
        let start = numbers.next()?.0;
        Some((start, numbers.last().map_or(start, |(number, _)| *number)))
    }

    /// The original's text on rows `first..=last`.
    pub fn lines_before(&self, first: usize, last: usize) -> Vec<&str> {
        let pairs = self.pairs(first, last);
        pairs
            .filter_map(|(left, _)| left.as_ref().map(|(_, text)| text.as_str()))
            .collect()
    }

    /// Rows `first..=last` as a patch has them: lines the file lost after
    /// `-`, then those it gained after `+`, and those unchanged after a
    /// blank.
    pub fn quoted(&self, first: usize, last: usize) -> Vec<String> {
        let (mut lines, mut gained) = (Vec::new(), Vec::new());
        let rows = (first.max(1)..=last).filter_map(|row| self.rows.get(row - 1));
        for row in rows {
            match row {
                Row::Lines {
                    left,
                    right,
                    changed: true,
                } => {
                    lines.extend(left.iter().map(|(_, text)| format!("-{text}")));
                    gained.extend(right.iter().map(|(_, text)| format!("+{text}")));
                }
                Row::Lines { right, .. } => {
                    lines.append(&mut gained);
                    lines.extend(right.iter().map(|(_, text)| format!(" {text}")));
                }
                Row::Note(_) => {}
            }
        }
        lines.append(&mut gained);
        lines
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

    /// The side that has every line, when the other has none: a file that
    /// is new, or gone.
    fn only(&self) -> Option<bool> {
        let lacks = |right_side: bool| self.rows.iter().all(|row| text(row, right_side).is_none());
        [true, false].into_iter().find(|side| lacks(!side))
    }

    /// The widths, in a window this wide, of the line numbers and of one
    /// version's part: half the window, or all of it for the only version.
    fn widths(&self, width: u16) -> (u16, u16) {
        let number = |side: &Side| side.as_ref().map_or(0, |(number, _)| *number);
        let last = self.rows.iter().rev().find_map(|row| match row {
            Row::Lines { left, right, .. } => Some(number(left).max(number(right))),
            Row::Note(_) => None,
        });
        // Room for the longest line number and a blank after it.
        let gutter = last.unwrap_or(0).to_string().len().max(3) as u16 + 1;
        let half = match self.only() {
            Some(_) => width,
            None => width.saturating_sub(1) / 2,
        };
        (gutter, half)
    }

    /// Move the text sideways by `by` columns, no further than its longest
    /// line; `row`'s end is where `usize::MAX` goes in a window this wide.
    pub fn slide(&mut self, by: isize, row: usize, width: u16) {
        let long = |row: &Row| {
            let chars = |right_side| text(row, right_side).map_or(0, |text| text.chars().count());
            chars(false).max(chars(true))
        };
        let (gutter, half) = self.widths(width);
        let room = half.saturating_sub(gutter) as usize;
        let end = |length: usize| length.saturating_sub(room);
        let longest = self.rows.iter().map(long).max().unwrap_or(0);
        self.shift = match by {
            isize::MAX => end(row
                .checked_sub(1)
                .and_then(|row| self.rows.get(row))
                .map_or(0, long)),
            _ => self.shift.saturating_add_signed(by).min(end(longest)),
        };
    }

    /// Both sides of a row, to search in: the cursor has no text to move
    /// along here, but the rows do have text.
    pub fn search_text(&self, row: usize) -> String {
        let Some(pair) = row.checked_sub(1).and_then(|row| self.rows.get(row)) else {
            return self.line_text(row);
        };
        let sides = [text(pair, false), text(pair, true)];
        sides.into_iter().flatten().collect::<Vec<_>>().join(" ")
    }

    /// Paint rows `top..` into `area`, the original in the left half.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let (gutter, half) = self.widths(area.width);
        let only = self.only();
        let middle = area.x + half;

        for (y, row) in (0..area.height).zip(top..self.line_count()) {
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
            if only.is_none() {
                buf.set_string(middle, y, "│", Style::new().fg(DIVIDER));
            }
            for (x, side, tint, which) in lines {
                // The only version there is has the window to itself.
                let x = match only {
                    Some(right_side) if right_side != (which == 1) => continue,
                    Some(_) => area.x,
                    None => x,
                };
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
                let colors = self.colors.get(row - 1);
                let colors = colors.and_then(|sides| sides[which].as_ref());
                paint(buf, (x + gutter, y), x + half, self.shift, text, colors);
            }
        }
    }
}

/// The text a row has on one side, if it has a line there.
fn text(row: &Row, right_side: bool) -> Option<&str> {
    let Row::Lines { left, right, .. } = row else {
        return None;
    };
    let side = if right_side { right } else { left };
    side.as_ref().map(|(_, text)| text.as_str())
}

/// Line up the lines of a unified diff: a run of removed lines sits beside
/// the added lines that replaced it, and unchanged lines sit beside themselves.
fn pair(lines: &[String]) -> Vec<Row> {
    // Tabs are widened so that a column of text is a column on screen.
    let widen = |text: &str| text.replace('\t', "    ");
    let (mut old, mut new) = (1, 1);
    // The numbered lines of a change, waiting to be put side by side.
    type Run = Vec<(usize, String)>;
    let (mut removed, mut added): (Run, Run) = (Vec::new(), Vec::new());
    let mut rows = Vec::new();
    let flush = |rows: &mut Vec<Row>, removed: &mut Run, added: &mut Run| {
        let rows_needed = removed.len().max(added.len());
        let (mut left, mut right) = (removed.drain(..), added.drain(..));
        for _ in 0..rows_needed {
            rows.push(Row::Lines {
                left: left.next(),
                right: right.next(),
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
                removed.push((old, widen(rest)));
                old += 1;
            }
            Some('+') => {
                added.push((new, widen(rest)));
                new += 1;
            }
            // Not lines of the file. The diff covers the whole file, so
            // numbering starts at 1 whatever the hunk header says.
            Some('\\') | Some('@') => {}
            Some(' ') | None => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(Row::Lines {
                    left: Some((old, widen(rest))),
                    right: Some((new, widen(rest))),
                    changed: false,
                });
                (old, new) = (old + 1, new + 1);
            }
            Some(_) => {
                flush(&mut rows, &mut removed, &mut added);
                rows.push(Row::Note(line.clone()));
            }
        }
    }
    flush(&mut rows, &mut removed, &mut added);
    rows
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
    fn rows_tell_the_lines_they_hold_now_and_before() {
        let lines = lines("@@ -1,4 +1,3 @@\n same\n-gone\n-also\n+new\n end");
        let file = Change {
            status: 'M',
            path: "a.rs".into(),
        };
        let diff = Diff::new(file, lines);
        // Rows: the name, same, gone|new, also|nothing, end.
        assert_eq!(diff.lines_now(0, 4), Some((1, 3)));
        assert_eq!(diff.lines_now(2, 2), Some((2, 2)));
        assert_eq!(diff.lines_now(3, 3), None);
        assert_eq!(diff.lines_before(3, 3), ["also"]);
    }

    #[test]
    fn changed_lines_sit_beside_what_they_replaced() {
        let diff =
            "@@ -1,4 +1,5 @@\n same\n-old\n-gone\n+new\n+\tmore\n+extra\n end\n\\ No newline";
        let row = |left, right, changed| Row::Lines {
            left,
            right,
            changed,
        };
        assert_eq!(
            pair(&lines(diff)),
            [
                row(side(1, "same"), side(1, "same"), false),
                row(side(2, "old"), side(2, "new"), true),
                row(side(3, "gone"), side(3, "    more"), true),
                row(None, side(4, "extra"), true),
                row(side(4, "end"), side(5, "end"), false),
            ]
        );
        // A new file has nothing on the left; a note is kept as it is.
        let new = pair(&lines("@@ -0,0 +1 @@\n+first"));
        assert_eq!(new, [row(None, side(1, "first"), true)]);
        let note = pair(&lines("Binary files a/x and b/x differ"));
        assert_eq!(note, [Row::Note("Binary files a/x and b/x differ".into())]);
    }

    #[test]
    fn long_lines_are_slid_into_view_and_a_new_file_has_the_whole_width() {
        let file = Change {
            status: 'M',
            path: "a.txt".into(),
        };
        let area = Rect::new(0, 0, 21, 2);
        let shown = |diff: &Diff| -> String {
            let mut buf = Buffer::empty(area);
            diff.render(&mut buf, area, 1);
            (0..21).map(|x| buf[(x, 0)].symbol()).collect()
        };
        // Each half is 10 wide: 4 of line number, 6 of text.
        let mut diff = Diff::new(file.clone(), lines("@@ -1 +1 @@\n-abcdefgh\n+abcdefghij"));
        assert_eq!(shown(&diff), "  1 abcdef│  1 abcdef");
        diff.slide(2, 1, 21);
        assert_eq!(shown(&diff), "  1 cdefgh│  1 cdefgh");
        // No further than the end of the longest line, which is where `$` goes.
        diff.slide(50, 1, 21);
        assert_eq!(
            (diff.shift, shown(&diff).as_str()),
            (4, "  1 efgh  │  1 efghij")
        );
        diff.slide(isize::MIN, 1, 21);
        assert_eq!(diff.shift, 0);
        diff.slide(isize::MAX, 1, 21);
        assert_eq!(diff.shift, 4);

        let new = Diff::new(file, lines("@@ -0,0 +1 @@\n+abcdefghijklmnopqrstuvwxyz"));
        assert_eq!(shown(&new), "  1 abcdefghijklmnopq");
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

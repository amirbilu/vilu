//! The text of a file, for reading, in its syntax colors.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};

use crate::highlight::{Colored, highlight};

/// Longer files are shown without colors, which would take too long.
const MAX_COLORED_LINES: usize = 5000;

pub struct File {
    path: PathBuf,
    lines: Vec<String>,
    /// Each line's syntax colors, for a kind of file whose syntax is known.
    colors: Option<Vec<Colored>>,
    /// When the file was last written, as far as these lines know.
    modified: Option<SystemTime>,
}

impl File {
    /// Fails for files that cannot be read or are not UTF-8 text.
    pub fn open(path: &Path) -> io::Result<File> {
        let modified = written(path);
        let text = fs::read_to_string(path)?;
        // Tabs are widened so a cursor column is a screen column.
        let widen = |line: &str| line.replace('\t', "    ");
        let lines: Vec<String> = text.lines().map(widen).collect();
        let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
        let colors = match lines.len() <= MAX_COLORED_LINES {
            true => highlight(&path.to_string_lossy(), &texts),
            false => None,
        };
        Ok(File {
            path: path.to_path_buf(),
            lines,
            colors,
            modified,
        })
    }

    /// The file as it is now, if it was written since these lines were read.
    pub fn reread(&self) -> Option<File> {
        (written(&self.path) != self.modified)
            .then(|| File::open(&self.path).ok())
            .flatten()
    }

    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    pub fn line_text(&self, row: usize) -> String {
        self.lines.get(row).cloned().unwrap_or_default()
    }

    /// Paint buffer rows `top..` into `area`.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        for (y, row) in (0..area.height).zip(top..self.lines.len()) {
            let plain = [(Color::Reset, self.lines[row].clone())];
            let colors = self.colors.as_ref().and_then(|colors| colors.get(row));
            let mut x = area.x;
            for (color, piece) in colors.map_or(&plain[..], Vec::as_slice) {
                let room = area.right().saturating_sub(x) as usize;
                (x, _) = buf.set_stringn(x, area.y + y, piece, room, Style::new().fg(*color));
            }
        }
    }
}

fn written(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|data| data.modified()).ok()
}

//! The text of a file, for reading, in its syntax colors.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use ratatui::{buffer::Buffer, layout::Rect};

use crate::highlight::{Colored, highlight, paint};

/// Longer files are shown without colors, which would take too long.
const MAX_COLORED_LINES: usize = 5000;

pub struct File {
    path: PathBuf,
    lines: Vec<String>,
    /// Each line's syntax colors, for a kind of file whose syntax is known.
    colors: Option<Vec<Colored>>,
    /// When the file was last written, as far as these lines know.
    modified: Option<SystemTime>,
    /// Text vilu has in itself, such as `:help`: not read from a file.
    own: bool,
}

impl File {
    /// Fails for files that cannot be read or are not UTF-8 text.
    pub fn open(path: &Path) -> io::Result<File> {
        let mut file = File::text(path, &fs::read_to_string(path)?);
        file.modified = written(path);
        file.own = false;
        Ok(file)
    }

    /// Text under a name, as if it were a file's.
    pub fn text(path: &Path, text: &str) -> File {
        // Tabs are widened so a cursor column is a screen column.
        let widen = |line: &str| line.replace('\t', "    ");
        let lines: Vec<String> = text.lines().map(widen).collect();
        let texts: Vec<&str> = lines.iter().map(String::as_str).collect();
        let colors = match lines.len() <= MAX_COLORED_LINES {
            true => highlight(&path.to_string_lossy(), &texts),
            false => None,
        };
        File {
            path: path.to_path_buf(),
            lines,
            colors,
            modified: None,
            own: true,
        }
    }

    /// The file as it is now, if it was written since these lines were read.
    pub fn reread(&self) -> Option<File> {
        (!self.own && written(&self.path) != self.modified)
            .then(|| File::open(&self.path).ok())
            .flatten()
    }

    /// Whether this is vilu's own text, with no file behind it.
    pub fn own(&self) -> bool {
        self.own
    }

    pub fn path(&self) -> &Path {
        &self.path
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
            let colors = self.colors.as_ref().and_then(|colors| colors.get(row));
            let at = (area.x, area.y + y);
            paint(buf, at, area.right(), 0, &self.lines[row], colors);
        }
    }
}

fn written(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|data| data.modified()).ok()
}

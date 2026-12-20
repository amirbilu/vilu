//! The text of a file, for reading, in its syntax colors.

use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

use ratatui::{buffer::Buffer, layout::Rect};

use crate::highlight::{Colored, highlight, paint};

/// Longer files are shown without colors, which would take too long.
const MAX_COLORED_LINES: usize = 5000;

/// Larger files are not opened: one is read whole, while nothing else is
/// done for anyone.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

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
    /// Fails for files that cannot be read, are not UTF-8 text or are
    /// larger than [`MAX_BYTES`], and for what is not a file, such as a
    /// pipe, which would be waited on with no end.
    pub fn open(path: &Path) -> io::Result<File> {
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        // No more is read than the most there may be, whatever size the
        // file says it has: it may grow, or say 0 as those in /proc do.
        let mut text = String::new();
        let read = fs::File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_string(&mut text)?;
        if read as u64 > MAX_BYTES {
            return Err(io::Error::other("larger than 16 MB"));
        }
        let mut file = File::text(path, &text);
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of this many bytes, in a folder of its own.
    fn sized(name: &str, bytes: u64) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("vilu-file-{name}-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("file.txt");
        fs::File::create(&path).unwrap().set_len(bytes).unwrap();
        path
    }

    #[test]
    fn a_file_too_large_to_read_at_once_is_not_opened() {
        let path = sized("large", MAX_BYTES + 1);
        let err = File::open(&path).err().expect("it was opened");
        assert_eq!(err.to_string(), "larger than 16 MB");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_largest_file_there_may_be_is_opened() {
        let path = sized("largest", MAX_BYTES);
        assert!(File::open(&path).is_ok());
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn what_is_not_a_file_is_not_opened() {
        let err = File::open(Path::new("/dev/null"))
            .err()
            .expect("it was opened");
        assert_eq!(err.to_string(), "not a regular file");
    }
}

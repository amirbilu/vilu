//! A directory listing: the root on the first row, then its entries, with the
//! contents of expanded directories indented beneath them.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use devicons::{Theme, icon_for_file};
use ignore::WalkBuilder;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

// Nerd Font glyphs: nf-fa-folder and nf-fa-folder_open.
const FOLDER: char = '\u{f07b}';
const FOLDER_OPEN: char = '\u{f07c}';

/// Icons need a Nerd Font in the terminal; `VILU_ICONS=0` turns them off.
pub fn icons_enabled() -> bool {
    !cfg!(test) && std::env::var("VILU_ICONS").map_or(true, |value| value != "0")
}

/// Upper bound on listed entries, so a huge directory cannot stall the UI.
const LIMIT: usize = 500;

pub struct Entry {
    /// 1 for the root's children, 2 for their children, and so on.
    pub depth: usize,
    pub name: String,
    pub is_dir: bool,
    pub path: PathBuf,
}

#[derive(Default)]
pub struct Tree {
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    expanded: HashSet<PathBuf>,
    /// Show an icon before each name instead of marking directories with `/`.
    icons: bool,
}

impl Tree {
    /// List `root` with its immediate subdirectories expanded, unless that
    /// makes the listing too long to show whole.
    pub fn new(root: PathBuf) -> Tree {
        let mut tree = Tree {
            root,
            icons: icons_enabled(),
            ..Tree::default()
        };
        tree.rescan();
        tree.expanded = tree
            .entries
            .iter()
            .filter(|entry| entry.is_dir)
            .map(|entry| entry.path.clone())
            .collect();
        tree.rescan();
        if tree.entries.len() >= LIMIT {
            tree.expanded.clear();
            tree.rescan();
        }
        tree
    }

    /// Read the directories again, keeping what is expanded.
    pub fn rescan(&mut self) {
        self.entries.clear();
        list(&self.root, &self.root, 1, &self.expanded, &mut self.entries);
    }

    /// The entry on a buffer row. The root's own row has none.
    pub fn entry(&self, row: usize) -> Option<&Entry> {
        self.entries.get(row.checked_sub(1)?)
    }

    /// Expand a collapsed directory, or collapse an expanded one.
    pub fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
        }
        self.rescan();
    }

    /// Make the parent directory the root, with only the directory we came
    /// from expanded. Returns that directory's row, or `None` at the top of
    /// the filesystem.
    pub fn go_up(&mut self) -> Option<usize> {
        let parent = self.root.parent()?.to_path_buf();
        let from = std::mem::replace(&mut self.root, parent);
        self.expanded = HashSet::from([from.clone()]);
        self.rescan();
        let at = self.entries.iter().position(|entry| entry.path == from);
        Some(at.map_or(0, |i| i + 1))
    }

    pub fn line_count(&self) -> usize {
        1 + self.entries.len()
    }

    pub fn line_text(&self, row: usize) -> String {
        if row == 0 {
            return title(&self.root);
        }
        let Some(entry) = self.entry(row) else {
            return String::new();
        };
        let indent = "  ".repeat(entry.depth - 1);
        match self.icon(entry) {
            Some((icon, _)) => format!("{indent}{icon} {}", entry.name),
            None if entry.is_dir => format!("{indent}{}/", entry.name),
            None => format!("{indent}{}", entry.name),
        }
    }

    /// The entry's icon and its color, when icons are on: a folder, open if
    /// expanded, or the file type's own.
    fn icon(&self, entry: &Entry) -> Option<(char, Color)> {
        if !self.icons {
            return None;
        }
        if entry.is_dir {
            let open = self.expanded.contains(&entry.path);
            return Some((if open { FOLDER_OPEN } else { FOLDER }, Color::Blue));
        }
        Some(file_icon(&entry.path))
    }

    /// Paint buffer rows `top..` into `area`.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        for (y, row) in (0..area.height).zip(top..self.line_count()) {
            let text = self.line_text(row);
            let line = match self.entry(row) {
                None => Line::styled(text, Style::new().add_modifier(Modifier::BOLD)),
                Some(entry) => {
                    let name = match entry.is_dir {
                        true => Style::new().fg(Color::Blue),
                        false => Style::new(),
                    };
                    match self.icon(entry) {
                        // Indent and icon in the icon's color, then the name.
                        Some((_, color)) => {
                            let split = text.len() - entry.name.len();
                            Line::from(vec![
                                Span::styled(text[..split].to_string(), Style::new().fg(color)),
                                Span::styled(text[split..].to_string(), name),
                            ])
                        }
                        None => Line::styled(text, name),
                    }
                }
            };
            buf.set_line(area.x, area.y + y, &line, area.width);
        }
    }
}

/// Append the contents of `dir`: directories first, then by name, descending
/// into expanded directories. Skips `.git` and whatever git ignores; the
/// global ignore file is matched from `root`, not from where the server runs.
fn list(root: &Path, dir: &Path, depth: usize, expanded: &HashSet<PathBuf>, out: &mut Vec<Entry>) {
    let walk = WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        // `.ignore` files are for search tools, not git.
        .ignore(false)
        .current_dir(root)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    // Each entry's kind is read once, before sorting: asked for again while
    // comparing, it could change under the sort as files come and go.
    let mut entries: Vec<Entry> = walk
        .filter_map(Result::ok)
        .filter(|entry| entry.depth() > 0)
        .map(|entry| Entry {
            depth,
            name: entry.file_name().to_string_lossy().into_owned(),
            is_dir: entry.file_type().is_some_and(|kind| kind.is_dir()),
            path: entry.into_path(),
        })
        .collect();
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    for entry in entries {
        if out.len() >= LIMIT {
            return;
        }
        let inside = (entry.is_dir && expanded.contains(&entry.path)).then(|| entry.path.clone());
        out.push(entry);
        if let Some(path) = inside {
            list(root, &path, depth + 1, expanded, out);
        }
    }
}

pub fn file_icon(path: &Path) -> (char, Color) {
    let icon = icon_for_file(path, &Some(Theme::Dark));
    let hex = u32::from_str_radix(icon.color.trim_start_matches('#'), 16).ok();
    let color = hex.map_or(Color::Reset, |rgb| {
        Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    });
    (icon.icon, color)
}

/// The name of the folder at `path` alone, or `/` for the top.
pub fn title(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::fs;

    /// `/srv/project` holding `src/main.rs` and `Cargo.toml`. Not on disk.
    pub fn sample() -> Tree {
        let entry = |depth, name: &str, path: &str, is_dir| Entry {
            depth,
            name: name.into(),
            is_dir,
            path: path.into(),
        };
        Tree {
            root: "/srv/project".into(),
            entries: vec![
                entry(1, "src", "/srv/project/src", true),
                entry(2, "main.rs", "/srv/project/src/main.rs", false),
                entry(1, "Cargo.toml", "/srv/project/Cargo.toml", false),
            ],
            expanded: HashSet::new(),
            icons: false,
        }
    }

    /// A real directory holding `b/d/deep.txt`, `b/c.txt`, `.hidden`, `a.txt`
    /// and a `.git`. The caller removes it.
    pub fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("vilu-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("b/d")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        for file in ["b/c.txt", "b/d/deep.txt", ".git/config", ".hidden"] {
            fs::write(root.join(file), "").unwrap();
        }
        fs::write(root.join("a.txt"), "hello\n\tworld\n").unwrap();
        // The name the system itself gives it, where the one for temporary
        // files is a link, as on macOS.
        root.canonicalize().unwrap()
    }

    fn rows(tree: &Tree) -> Vec<String> {
        (1..tree.line_count())
            .map(|row| tree.line_text(row))
            .collect()
    }

    #[test]
    fn rows_are_the_root_then_indented_entries() {
        let tree = sample();
        assert_eq!(tree.line_text(0), "project");
        assert_eq!(rows(&tree), ["src/", "  main.rs", "Cargo.toml"]);
        assert_eq!(tree.line_text(9), "");
    }

    #[test]
    fn starts_one_level_expanded_and_toggles_directories() {
        let root = fixture("tree-toggle");
        let mut tree = Tree::new(root.clone());
        assert_eq!(rows(&tree), ["b/", "  d/", "  c.txt", ".hidden", "a.txt"]);

        tree.toggle(&root.join("b/d"));
        assert_eq!(
            rows(&tree),
            ["b/", "  d/", "    deep.txt", "  c.txt", ".hidden", "a.txt"]
        );
        tree.toggle(&root.join("b"));
        assert_eq!(rows(&tree), ["b/", ".hidden", "a.txt"]);

        // A rescan picks up new files and keeps what was expanded.
        tree.toggle(&root.join("b"));
        fs::write(root.join("b/d/new.txt"), "").unwrap();
        tree.rescan();
        assert_eq!(tree.line_text(3), "    deep.txt");
        assert_eq!(tree.line_text(4), "    new.txt");

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn go_up_lists_the_parent_and_finds_where_we_came_from() {
        let root = fixture("tree-up");
        let mut tree = Tree::new(root.join("b"));
        assert_eq!(rows(&tree), ["d/", "  deep.txt", "c.txt"]);

        let row = tree.go_up().unwrap();
        assert_eq!(tree.root, root);
        assert_eq!(tree.line_text(row), "b/");

        fs::remove_dir_all(&root).unwrap();
        assert_eq!(Tree::new("/".into()).go_up(), None);
    }

    #[test]
    fn hides_what_git_ignores_but_not_what_search_tools_do() {
        let root = fixture("tree-ignore");
        fs::write(root.join(".gitignore"), "a.txt\n").unwrap();
        fs::write(root.join(".ignore"), "b/\n").unwrap();
        let tree = Tree::new(root.clone());
        assert_eq!(
            rows(&tree),
            ["b/", "  d/", "  c.txt", ".gitignore", ".hidden", ".ignore"]
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn icons_replace_the_trailing_slash() {
        let root = fixture("tree-icons");
        let mut tree = Tree::new(root.clone());
        tree.icons = true;
        let b_closed = format!("{FOLDER} b");
        assert_eq!(tree.line_text(1), format!("{FOLDER_OPEN} b"));
        assert_eq!(tree.line_text(2), format!("  {FOLDER} d"));
        // A file's icon comes from its type and is followed by its name.
        let file = tree.line_text(3);
        assert!(file.starts_with("  ") && file.ends_with(" c.txt"), "{file}");
        assert_eq!(file.chars().count(), "  ? c.txt".chars().count());

        let area = Rect::new(0, 0, 20, 4);
        let mut buf = Buffer::empty(area);
        tree.render(&mut buf, area, 0);
        assert_eq!(buf[(0, 1)].symbol(), FOLDER_OPEN.to_string());
        assert_eq!((buf[(0, 1)].fg, buf[(2, 1)].fg), (Color::Blue, Color::Blue));
        assert_eq!((buf[(4, 3)].symbol(), buf[(4, 3)].fg), ("c", Color::Reset));
        assert!(matches!(buf[(2, 3)].fg, Color::Rgb(..)));

        tree.toggle(&root.join("b"));
        assert_eq!(tree.line_text(1), b_closed);
        fs::remove_dir_all(&root).unwrap();
    }
}

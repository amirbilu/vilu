//! The files that differ from the main branch: one of the side column's two views.

use std::path::Path;

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{
    git::{Change, Git},
    theme::{ADDED, CHANGES, DELETED, DIVIDER, INACTIVE_TAB, UNTRACKED},
    tree::{file_icon, icons_enabled},
};

#[derive(Default)]
pub struct Changes {
    /// The current session's repository, if it is in one.
    pub git: Option<Git>,
}

impl Changes {
    fn files(&self) -> &[Change] {
        self.git.as_ref().map_or(&[], |git| &git.files)
    }

    /// The change on this row, which follows the heading.
    pub fn change(&self, row: usize) -> Option<&Change> {
        self.files().get(row.checked_sub(1)?)
    }

    /// The heading and one row per file, or a row saying there are none.
    pub fn line_count(&self) -> usize {
        1 + self.files().len().max(1)
    }

    /// A file's row in pieces: its status, its icon, its name, and the
    /// folder it is in, which comes last so that long paths lose that first.
    fn pieces(&self, file: &Change) -> [String; 4] {
        let (folder, name) = match file.path.rsplit_once('/') {
            Some((folder, name)) => (format!("  {folder}/"), name),
            None => (String::new(), file.path.as_str()),
        };
        let icon = match icons_enabled() {
            true => format!("{} ", file_icon(Path::new(&file.path)).0),
            false => String::new(),
        };
        [format!("{} ", file.status), icon, name.to_string(), folder]
    }

    /// The project and the branch, and the main branch it is compared with
    /// if that is another.
    fn heading(&self) -> [String; 2] {
        let Some(git) = &self.git else {
            return ["changes".into(), String::new()];
        };
        let icon = if icons_enabled() { "\u{e0a0} " } else { "" };
        let branch = match git.base.as_deref() {
            Some(base) if base != git.branch => format!("  {icon}{} vs {base}", git.branch),
            _ => format!("  {icon}{}", git.branch),
        };
        [git.project.clone(), branch]
    }

    pub fn line_text(&self, row: usize) -> String {
        match (row, self.change(row)) {
            (0, _) => self.heading().concat(),
            (_, Some(file)) => self.pieces(file).concat(),
            (1, None) if self.git.is_none() => "not a git repository".into(),
            (1, None) => "none".into(),
            _ => String::new(),
        }
    }

    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        for y in 0..area.height {
            let row = top + y as usize;
            if row >= self.line_count() {
                break;
            }
            let line = match self.change(row) {
                None if row == 0 => {
                    let [project, branch] = self.heading();
                    let branch = Span::styled(branch, Style::new().fg(INACTIVE_TAB));
                    Line::from(vec![Span::styled(project, bold), branch])
                }
                None => Line::styled(self.line_text(row), Style::new().fg(INACTIVE_TAB)),
                Some(file) => {
                    let color = match file.status {
                        'A' => ADDED,
                        'D' => DELETED,
                        '?' => UNTRACKED,
                        _ => CHANGES,
                    };
                    let [status, icon, name, folder] = self.pieces(file);
                    let icon_color = file_icon(Path::new(&file.path)).1;
                    Line::from(vec![
                        Span::styled(status, bold.fg(color)),
                        Span::styled(icon, Style::new().fg(icon_color)),
                        Span::raw(name),
                        Span::styled(folder, Style::new().fg(DIVIDER)),
                    ])
                }
            };
            buf.set_line(area.x, area.y + y, &line, area.width);
            // The count goes at the right end of the heading: in words when
            // they fit, or else as the bare number.
            if let (0, Some(git)) = (row, &self.git) {
                let (words, color) = match git.files.len() {
                    0 => ("no changes".to_string(), ADDED),
                    1 => ("1 change".to_string(), CHANGES),
                    n => (format!("{n} changes"), CHANGES),
                };
                let room = (area.width as usize).saturating_sub(line.width() + 2);
                let number = git.files.len().to_string();
                let text = if words.len() <= room { words } else { number };
                // "no changes" has no short form.
                if text.len() <= room && text != "0" {
                    let x = area.right() - text.len() as u16;
                    buf.set_string(x, area.y + y, text, Style::new().fg(color));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_each_changed_file_under_a_heading() {
        let mut changes = Changes::default();
        assert_eq!(changes.line_text(0), "changes");
        assert_eq!(changes.line_text(1), "not a git repository");
        assert_eq!(changes.line_count(), 2);

        let change = |status, path: &str| Change {
            status,
            path: path.into(),
        };
        changes.git = Some(Git {
            project: "project".into(),
            branch: "topic".into(),
            root: "/srv/project".into(),
            base: Some("master".into()),
            against: None,
            files: vec![],
        });
        assert_eq!(changes.line_text(1), "none");
        changes.git.as_mut().unwrap().files = vec![change('M', "src/app.rs"), change('?', "notes")];
        assert_eq!(changes.line_count(), 3);
        assert_eq!(changes.line_text(0), "project  topic vs master");
        let area = Rect::new(0, 0, 40, 1);
        let mut buf = Buffer::empty(area);
        changes.render(&mut buf, area, 0);
        let drawn: String = (0..40).map(|x| buf[(x, 0)].symbol()).collect();
        assert!(drawn.ends_with(" 2 changes"), "{drawn}");
        changes.git.as_mut().unwrap().branch = "master".into();
        assert_eq!(changes.line_text(0), "project  master");
        assert_eq!(changes.line_text(1), "M app.rs  src/");
        assert_eq!(changes.line_text(2), "? notes");
        assert_eq!(changes.change(0), None);
        assert_eq!(changes.change(2).unwrap().path, "notes");
    }
}

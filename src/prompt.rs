//! The one-line prompt that asks which directory a new session starts in.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

pub struct Prompt {
    /// The path typed so far, which may start with `~`.
    pub text: String,
    /// The directories the last part of the path could be the start of.
    pub matches: Vec<String>,
    /// The match picked from the list, if one is.
    pub selected: Option<usize>,
    /// Why Enter was refused.
    pub note: String,
    /// What a relative path is relative to.
    base: PathBuf,
}

impl Prompt {
    /// Ask, starting from `base` so that a directory near it is a few keys away.
    pub fn new(base: PathBuf) -> Prompt {
        let mut text = shorten(&base);
        if !text.ends_with('/') {
            text.push('/');
        }
        let mut prompt = Prompt {
            text,
            matches: Vec::new(),
            selected: None,
            note: String::new(),
            base,
        };
        prompt.edited();
        prompt
    }

    pub fn insert(&mut self, text: &str) {
        self.text.push_str(text);
        self.edited();
    }

    pub fn backspace(&mut self) {
        self.text.pop();
        self.edited();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.edited();
    }

    /// Delete back to the previous `/`, as Ctrl-w does a word.
    pub fn delete_segment(&mut self) {
        let kept = self.text.trim_end_matches('/').rfind('/');
        self.text.truncate(kept.map_or(0, |at| at + 1));
        self.edited();
    }

    /// Where the last part of the path starts.
    fn cut(&self) -> usize {
        self.text.rfind('/').map_or(0, |at| at + 1)
    }

    /// List the matches again, the path having changed.
    fn edited(&mut self) {
        self.note.clear();
        self.selected = None;
        let (parent, start) = self.text.split_at(self.cut());
        // Hidden directories are offered only once a dot is typed.
        let fits = |name: &String| {
            name.starts_with(start) && (start.starts_with('.') || !name.starts_with('.'))
        };
        let mut names: Vec<String> = fs::read_dir(self.resolve(parent))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(fits)
            .collect();
        names.sort();
        self.matches = names;
    }

    /// Pick the match `delta` down the list from the one picked, going
    /// round at either end. The first move picks the first, or the last.
    pub fn select(&mut self, delta: isize) {
        let count = self.matches.len() as isize;
        if count > 0 {
            let from = self
                .selected
                .map_or(if delta > 0 { -1 } else { 0 }, |at| at as isize);
            self.selected = Some((from + delta).rem_euclid(count) as usize);
        }
    }

    /// The path with the picked match as its last part.
    fn picked(&self) -> Option<String> {
        let name = self.matches.get(self.selected?)?;
        Some(format!("{}{name}/", &self.text[..self.cut()]))
    }

    /// Step into the picked directory. With none picked, complete the last
    /// part of the path as far as the matches agree, and step into the
    /// directory when there is only one.
    pub fn complete(&mut self) {
        if let Some(path) = self.picked() {
            self.text = path;
            return self.edited();
        }
        if self.text == "~" {
            return self.insert("/");
        }
        let Some(first) = self.matches.first() else {
            return;
        };
        let mut common = first.clone();
        for name in &self.matches[1..] {
            let same = common.chars().zip(name.chars()).take_while(|(a, b)| a == b);
            let length = same.map(|(c, _)| c.len_utf8()).sum();
            common.truncate(length);
        }
        if self.matches.len() == 1 {
            common.push('/');
        }
        self.text.truncate(self.cut());
        self.insert(&common);
    }

    /// The directory picked, or else the one typed, if it is one.
    pub fn dir(&self) -> Option<PathBuf> {
        let text = self.picked().unwrap_or_else(|| self.text.clone());
        let path = fs::canonicalize(self.resolve(&text)).ok()?;
        path.is_dir().then_some(path)
    }

    /// The path `text` names: `~` is the home directory, and anything
    /// relative starts from the base.
    fn resolve(&self, text: &str) -> PathBuf {
        let home = env::var_os("HOME").map(PathBuf::from);
        let path = match (text.strip_prefix('~'), home) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                home.join(rest.trim_start_matches('/'))
            }
            _ => PathBuf::from(text),
        };
        self.base.join(path)
    }
}

/// `path` with the home directory shortened to `~`.
pub fn shorten(path: &Path) -> String {
    let home = env::var_os("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.is_empty() && rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) if !home.is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::tests::fixture;

    /// A prompt in a directory holding `b/d`, `.git` and some files.
    fn prompt(name: &str) -> (Prompt, PathBuf) {
        // Canonical, as the temporary directory may be reached through a link.
        let root = fs::canonicalize(fixture(name)).unwrap();
        let mut prompt = Prompt::new(root.clone());
        prompt.text = format!("{}/", root.display());
        (prompt, root)
    }

    #[test]
    fn the_matches_follow_the_typing_and_tab_completes_them() {
        let (mut prompt, root) = prompt("prompt-tab");
        fs::create_dir_all(root.join("build")).unwrap();
        let typed = |prompt: &Prompt| prompt.text[root.as_os_str().len()..].to_string();

        // Files and hidden directories are not offered.
        prompt.backspace();
        prompt.insert("/");
        assert_eq!(prompt.matches, ["b", "build"]);
        prompt.complete();
        assert_eq!((typed(&prompt).as_str(), prompt.matches.len()), ("/b", 2));
        prompt.insert("u");
        assert_eq!(prompt.matches, ["build"]);
        prompt.complete();
        assert_eq!(typed(&prompt), "/build/");
        assert!(prompt.matches.is_empty());

        prompt.delete_segment();
        prompt.insert(".");
        prompt.complete();
        assert_eq!(typed(&prompt), "/.git/");

        prompt.delete_segment();
        prompt.insert("zz");
        prompt.complete();
        assert_eq!((typed(&prompt).as_str(), prompt.matches.len()), ("/zz", 0));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_directory_is_what_was_typed_if_it_is_one() {
        let (mut prompt, root) = prompt("prompt-dir");
        assert_eq!(prompt.dir(), Some(root.clone()));
        prompt.insert("b/d/..");
        assert_eq!(prompt.dir(), Some(root.join("b")));
        // A relative path starts from the base.
        prompt.clear();
        prompt.insert("b/d");
        assert_eq!(prompt.dir(), Some(root.join("b/d")));
        prompt.clear();
        prompt.insert("a.txt");
        assert_eq!(prompt.dir(), None);
        prompt.insert("/missing");
        assert_eq!(prompt.dir(), None);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_match_can_be_picked_from_the_list_and_stepped_into() {
        let (mut prompt, root) = prompt("prompt-pick");
        fs::create_dir_all(root.join("build")).unwrap();
        prompt.backspace();
        prompt.insert("/");
        // Up from nothing is the last; the list goes round.
        prompt.select(-1);
        assert_eq!(prompt.selected, Some(1));
        prompt.select(1);
        assert_eq!(prompt.selected, Some(0));
        assert_eq!(prompt.dir(), Some(root.join("b")));

        prompt.complete();
        assert!(prompt.text.ends_with("/b/"));
        assert_eq!(
            (prompt.matches.as_slice(), prompt.selected),
            (&["d".to_string()][..], None)
        );
        prompt.select(1);
        assert_eq!(prompt.dir(), Some(root.join("b/d")));
        // Typing lets go of the pick.
        prompt.insert("x");
        assert_eq!((prompt.selected, prompt.dir()), (None, None));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn editing_deletes_a_character_or_a_part_of_the_path() {
        let mut prompt = Prompt::new("/srv/project".into());
        assert_eq!(prompt.text, "/srv/project/");
        prompt.delete_segment();
        assert_eq!(prompt.text, "/srv/");
        prompt.insert("www");
        prompt.backspace();
        assert_eq!(prompt.text, "/srv/ww");
        prompt.delete_segment();
        prompt.delete_segment();
        assert_eq!(prompt.text, "/");
    }
}

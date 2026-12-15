//! The tabs saved between runs, reopened on the next start: each one's
//! folder, and which was shown. One folder a line, after the shown one's
//! number.

use std::{
    env, fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, PartialEq)]
pub struct Saved {
    pub folders: Vec<PathBuf>,
    /// Which of `folders` was shown.
    pub shown: usize,
}

/// `$XDG_STATE_HOME/vilu2/tabs`, else `~/.local/state/vilu2/tabs`.
pub fn file() -> Option<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|base| !base.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("vilu2").join("tabs"))
}

/// What was saved, if anything was.
pub fn load(file: &Path) -> Option<Saved> {
    let text = fs::read(file).ok()?;
    let mut lines = text.split(|&byte| byte == b'\n');
    let shown = std::str::from_utf8(lines.next()?)
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let folders = lines
        .filter(|line| !line.is_empty())
        .map(|line| PathBuf::from(std::ffi::OsStr::from_bytes(line)))
        .collect();
    Some(Saved { folders, shown })
}

/// Keep `saved` for the next start. A folder that cannot be kept is no
/// reason to stop: it is left for next time.
pub fn save(file: &Path, saved: &Saved) {
    let mut text = format!("{}\n", saved.shown).into_bytes();
    for folder in &saved.folders {
        text.extend_from_slice(folder.as_os_str().as_bytes());
        text.push(b'\n');
    }
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    // Written aside and moved into place, so a crash leaves the old one.
    let aside = file.with_extension("new");
    if fs::write(&aside, text).is_ok() {
        let _ = fs::rename(&aside, file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_saved_is_loaded() {
        let dir = env::temp_dir().join(format!("vilu2-state-{}", std::process::id()));
        let file = dir.join("vilu2/tabs");
        assert_eq!(load(&file), None);
        let saved = Saved {
            folders: vec!["/srv/one".into(), "/srv/with space".into()],
            shown: 1,
        };
        save(&file, &saved);
        assert_eq!(load(&file), Some(saved));
        fs::remove_dir_all(&dir).unwrap();
    }
}

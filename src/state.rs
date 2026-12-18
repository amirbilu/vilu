//! The tabs saved between runs, reopened on the next start: each one's
//! folder, the agent session running in it, and which was shown. One tab a
//! line, after the shown one's number: its folder, then, if an agent ran
//! there, a NUL, the agent's name, a NUL and its session's id. No path
//! holds a NUL.

use std::{
    env, fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, PartialEq)]
pub struct Saved {
    pub tabs: Vec<(PathBuf, Option<Session>)>,
    /// Which of `tabs` was shown.
    pub shown: usize,
}

/// An agent's session, to go back to after a restart: the agent, by the
/// name `:tabnew` takes, and the id the agent gave the session.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Session {
    pub agent: String,
    pub id: String,
}

/// `$XDG_STATE_HOME/vilu/tabs`, else `~/.local/state/vilu/tabs`.
pub fn file() -> Option<PathBuf> {
    Some(folder()?.join("tabs"))
}

/// `$XDG_STATE_HOME/vilu`, else `~/.local/state/vilu`: what vilu keeps.
pub fn folder() -> Option<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .filter(|base| !base.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("vilu"))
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
    let tabs = lines
        .filter(|line| !line.is_empty())
        .map(|line| {
            let mut parts = line.split(|&byte| byte == 0);
            let folder = PathBuf::from(std::ffi::OsStr::from_bytes(parts.next().unwrap_or(b"")));
            let text = |part: Option<&[u8]>| String::from_utf8(part?.to_vec()).ok();
            let session = text(parts.next())
                .zip(text(parts.next()))
                .map(|(agent, id)| Session { agent, id });
            (folder, session)
        })
        .collect();
    Some(Saved { tabs, shown })
}

/// Keep `saved` for the next start. A folder that cannot be kept is no
/// reason to stop: it is left for next time.
pub fn save(file: &Path, saved: &Saved) {
    let mut text = format!("{}\n", saved.shown).into_bytes();
    for (folder, session) in &saved.tabs {
        text.extend_from_slice(folder.as_os_str().as_bytes());
        if let Some(session) = session {
            text.extend_from_slice(format!("\0{}\0{}", session.agent, session.id).as_bytes());
        }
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
        let dir = env::temp_dir().join(format!("vilu-state-{}", std::process::id()));
        let file = dir.join("vilu/tabs");
        assert_eq!(load(&file), None);
        let claude = Session {
            agent: "Claude".into(),
            id: "0a1b-2c".into(),
        };
        let saved = Saved {
            tabs: vec![
                ("/srv/one".into(), None),
                ("/srv/with space".into(), Some(claude)),
            ],
            shown: 1,
        };
        save(&file, &saved);
        assert_eq!(load(&file), Some(saved));
        // As 0.7.0 saved them: folders alone.
        fs::write(&file, "0\n/srv/one\n").unwrap();
        assert_eq!(load(&file).unwrap().tabs, [("/srv/one".into(), None)]);
        fs::remove_dir_all(&dir).unwrap();
    }
}

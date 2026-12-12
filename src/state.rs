//! The tabs that are reopened the next time the program starts in the same
//! directory.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::agent::Agent;

/// The open sessions, as saved between runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// What each session runs. Tabs saved for another command are not reopened.
    pub command: Vec<String>,
    /// Which of `sessions` was showing.
    pub current: usize,
    pub sessions: Vec<Saved>,
}

/// One session tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// The tab's name: the program's, until it sets a terminal title.
    pub name: String,
    /// The directory to start it in.
    pub dir: PathBuf,
    /// The agent's id for its conversation, which lets it be resumed.
    pub id: Option<String>,
}

impl Saved {
    /// A new session of `command` in `dir`.
    pub fn fresh(command: &[String], dir: PathBuf) -> Saved {
        let program = command.first().and_then(|program| {
            let name = Path::new(program).file_name()?;
            Some(name.to_string_lossy().into_owned())
        });
        Saved {
            name: program.unwrap_or_else(|| "shell".into()),
            dir,
            id: Agent::of(command).and_then(|agent| agent.new_id(command)),
        }
    }
}

/// The command line that starts or resumes `session`.
pub fn launch(command: &[String], session: &Saved) -> Vec<String> {
    match Agent::of(command) {
        Some(agent) => agent.launch(command, session.id.as_deref()),
        None => command.to_vec(),
    }
}

/// Where the tabs opened from `dir` are saved.
pub fn file(dir: &Path) -> Option<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".local/state")))?;
    let name = dir.to_string_lossy().replace('/', "%");
    Some(base.join("vilu").join(format!("{name}.json")))
}

pub fn load(file: &Path) -> Option<State> {
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

/// Write `state` to `file`.
pub fn save(file: &Path, state: &State) {
    let Ok(text) = serde_json::to_vec_pretty(state) else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    // Written beside the file and moved over it, so a crash can't leave half a file.
    let partial = file.with_extension("json.tmp");
    if fs::write(&partial, text).is_ok() {
        let _ = fs::rename(&partial, file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn claude_sessions_get_an_id_and_other_programs_do_not() {
        let claude = Saved::fresh(&words("/usr/bin/claude --model opus"), "/work".into());
        assert_eq!(claude.name, "claude");
        assert_eq!(claude.id.as_ref().map(String::len), Some(36));
        assert_eq!(Saved::fresh(&words("fish"), "/work".into()).id, None);
        assert_eq!(Saved::fresh(&words("claude -c"), "/".into()).id, None);
        assert_eq!(
            Saved::fresh(&words("claude --resume=x"), "/".into()).id,
            None
        );
        assert_eq!(Saved::fresh(&[], "/work".into()).name, "shell");
    }

    #[test]
    fn saved_tabs_are_read_back() {
        let dir = env::temp_dir().join(format!("vilu-state-{}", std::process::id()));
        let file = dir.join("tabs.json");
        let state = State {
            command: words("claude"),
            current: 1,
            sessions: vec![
                Saved::fresh(&words("claude"), "/a".into()),
                Saved::fresh(&words("claude"), "/b".into()),
            ],
        };
        save(&file, &state);
        assert_eq!(load(&file), Some(state));
        let _ = fs::remove_dir_all(dir);
    }
}

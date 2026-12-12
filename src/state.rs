//! The tabs that are reopened the next time the program starts in the same
//! directory.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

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
    /// The Claude Code session id, which lets its conversation be resumed.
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
            id: tracks_claude(command).then(|| uuid::Uuid::new_v4().to_string()),
        }
    }
}

/// The options that pick which conversation Claude Code opens.
const PICKS: [&str; 5] = ["--session-id", "-r", "--resume", "-c", "--continue"];

fn picks(arg: &str) -> bool {
    PICKS.contains(&arg.split('=').next().unwrap_or_default())
}

/// Whether `command` is Claude Code started without picking a conversation,
/// so that we can pick it and resume it later.
fn tracks_claude(command: &[String]) -> bool {
    let Some((program, args)) = command.split_first() else {
        return false;
    };
    let is_claude = Path::new(program).file_name() == Some("claude".as_ref());
    is_claude && !args.iter().any(|arg| picks(arg))
}

/// `command` without what picks a conversation, and the conversation picked:
/// what was asked for goes to the first tab, and every other gets its own.
pub fn unpicked(command: &[String]) -> Vec<String> {
    let mut args = command.iter().peekable();
    let mut kept = Vec::new();
    while let Some(arg) = args.next() {
        if !picks(arg) {
            kept.push(arg.clone());
            continue;
        }
        // The id or search after `--resume`, `-r` or `--session-id`.
        let valued = !arg.contains('=') && !matches!(arg.as_str(), "-c" | "--continue");
        if valued {
            args.next_if(|next| !next.starts_with('-'));
        }
    }
    kept
}

/// The command line that starts or resumes `session`.
pub fn launch(command: &[String], session: &Saved) -> Vec<String> {
    launch_with(command, session, has_transcript)
}

fn launch_with(command: &[String], session: &Saved, resumable: fn(&str) -> bool) -> Vec<String> {
    // A session of its own is not to be sent to the one the command picks.
    let mut args = match session.id {
        Some(_) => unpicked(command),
        None => command.to_vec(),
    };
    if let Some(id) = &session.id {
        // A session nothing was said in has no conversation to resume, and
        // its id is still free.
        let flag = if resumable(id) {
            "--resume"
        } else {
            "--session-id"
        };
        args.extend([flag.to_string(), id.clone()]);
    }
    args
}

/// Where Claude Code keeps its own files.
fn claude_dir() -> Option<PathBuf> {
    env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".claude")))
}

/// The conversation the Claude Code process `pid` is in now, and the
/// directory it belongs to. `/clear` and `/resume` change it under us; Claude
/// Code notes the current one in a file named after its process.
pub fn running_claude(pid: u32) -> Option<(String, PathBuf)> {
    let file = claude_dir()?.join("sessions").join(format!("{pid}.json"));
    session_note(&fs::read(file).ok()?)
}

fn session_note(note: &[u8]) -> Option<(String, PathBuf)> {
    let note: serde_json::Value = serde_json::from_slice(note).ok()?;
    let id = note.get("sessionId")?.as_str()?;
    let dir = note.get("cwd")?.as_str()?;
    Some((id.to_string(), PathBuf::from(dir)))
}

/// Whether Claude Code has a conversation saved under this session id.
fn has_transcript(id: &str) -> bool {
    let Some(projects) = claude_dir().and_then(|dir| fs::read_dir(dir.join("projects")).ok())
    else {
        return false;
    };
    let file = format!("{id}.jsonl");
    projects
        .flatten()
        .any(|project| project.path().join(&file).is_file())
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
    fn new_tabs_leave_the_conversation_the_command_picks_to_the_first() {
        let picked = |line| unpicked(&words(line));
        assert_eq!(
            picked("claude --resume abc --model opus"),
            words("claude --model opus")
        );
        assert_eq!(picked("claude -r=abc -c --continue"), words("claude"));
        assert_eq!(picked("claude --session-id abc"), words("claude"));
        assert_eq!(picked("claude -r --verbose"), words("claude --verbose"));
        // A tab of its own is launched as its own, whatever the command picks.
        let tab = Saved::fresh(&picked("claude --resume abc"), "/work".into());
        let id = tab.id.clone().unwrap();
        let launched = launch_with(&words("claude --resume abc"), &tab, |_| false);
        assert_eq!(launched, words(&format!("claude --session-id {id}")));
    }

    #[test]
    fn a_session_is_resumed_only_once_it_has_a_conversation() {
        let session = Saved {
            name: "claude".into(),
            dir: "/work".into(),
            id: Some("abc".into()),
        };
        let command = words("claude");
        let resumed = launch_with(&command, &session, |_| true);
        assert_eq!(resumed, words("claude --resume abc"));
        let started = launch_with(&command, &session, |_| false);
        assert_eq!(started, words("claude --session-id abc"));
        let shell = Saved::fresh(&words("fish"), "/work".into());
        assert_eq!(launch_with(&words("fish"), &shell, |_| true), words("fish"));
    }

    #[test]
    fn the_running_conversation_is_read_from_claude_codes_note() {
        let note = br#"{"pid": 7, "sessionId": "abc", "cwd": "/work", "status": "idle"}"#;
        assert_eq!(session_note(note), Some(("abc".into(), "/work".into())));
        assert_eq!(session_note(b"{}"), None);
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

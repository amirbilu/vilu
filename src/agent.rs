//! What vilu knows of the agents it runs: how a conversation is picked,
//! started and resumed, how to follow the one a running agent is in, and
//! how to point it at lines of a file. Claude Code is the only one so far;
//! another is one more variant, and the compiler lists every place to say
//! how it does each of these.

use std::{
    collections::HashMap,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// What an agent says it is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Work {
    Busy,
    /// Asking something, such as whether it may run a command.
    Waiting,
    /// At its prompt.
    Idle,
}

/// By the agent's process: the conversation it is in now, the directory
/// that belongs to, and what it is doing.
pub type Notes = HashMap<u32, (String, PathBuf, Work)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
}

impl Agent {
    /// What vilu runs when given no command.
    pub const DEFAULT: Agent = Agent::Claude;
    const ALL: [Agent; 1] = [Agent::Claude];

    pub fn program(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
        }
    }

    /// The agent `command` runs, by its program's name.
    pub fn of(command: &[String]) -> Option<Agent> {
        let name = Path::new(command.first()?).file_name()?;
        Agent::ALL.into_iter().find(|agent| name == agent.program())
    }

    /// Whether `arg` picks which conversation to open: `Some(true)` when the
    /// argument after it may be what it picks.
    fn picks(self, arg: &str) -> Option<bool> {
        let (name, valued) = match arg.split_once('=') {
            Some((name, _)) => (name, false),
            None => (arg, true),
        };
        match self {
            Agent::Claude => match name {
                "--session-id" | "-r" | "--resume" => Some(valued),
                "-c" | "--continue" => Some(false),
                _ => None,
            },
        }
    }

    /// Whether `command` already picks a conversation.
    fn picked(self, command: &[String]) -> bool {
        command.iter().skip(1).any(|arg| self.picks(arg).is_some())
    }

    /// `command` without what picks a conversation, and the conversation
    /// picked.
    fn unpicked(self, command: &[String]) -> Vec<String> {
        let mut args = command.iter().peekable();
        let mut kept = Vec::new();
        while let Some(arg) = args.next() {
            match self.picks(arg) {
                None => kept.push(arg.clone()),
                Some(true) => drop(args.next_if(|next| !next.starts_with('-'))),
                Some(false) => {}
            }
        }
        kept
    }

    /// The id of a new conversation, chosen before it starts so that it can
    /// be resumed later; none when the agent picks its own.
    pub fn new_id(self, command: &[String]) -> Option<String> {
        if self.picked(command) {
            return None;
        }
        match self {
            Agent::Claude => Some(uuid::Uuid::new_v4().to_string()),
        }
    }

    /// The command line that starts or resumes conversation `id`.
    pub fn launch(self, command: &[String], id: Option<&str>) -> Vec<String> {
        self.launch_with(command, id, has_transcript)
    }

    fn launch_with(
        self,
        command: &[String],
        id: Option<&str>,
        resumable: fn(&str) -> bool,
    ) -> Vec<String> {
        let Some(id) = id else {
            return command.to_vec();
        };
        // A conversation of its own is not to be sent to the one the command picks.
        let mut args = self.unpicked(command);
        match self {
            // One nothing was said in has nothing to resume, and its id is still free.
            Agent::Claude => {
                let flag = if resumable(id) {
                    "--resume"
                } else {
                    "--session-id"
                };
                args.extend([flag.to_string(), id.to_string()]);
            }
        }
        args
    }

    /// What the agents running as `program` say of themselves: `/clear` and
    /// `/resume` change the conversation under us. `pids` are our own. This
    /// runs a program, so it is not for where keys are waited on.
    pub fn notes(self, program: &str, pids: &[u32]) -> Notes {
        match self {
            Agent::Claude => {
                // The way Claude Code gives for asking it from outside.
                let asked = Command::new(program)
                    .args(["agents", "--json"])
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
                    .filter(|told| told.status.success())
                    .and_then(|told| serde_json::from_slice(&told.stdout).ok());
                let list: Vec<serde_json::Value> = asked.unwrap_or_else(|| {
                    // One too old to be asked still notes the same in a
                    // file named after each process.
                    let note = |pid: &u32| {
                        let file = claude_dir()?.join("sessions").join(format!("{pid}.json"));
                        serde_json::from_slice(&fs::read(file).ok()?).ok()
                    };
                    pids.iter().filter_map(note).collect()
                });
                list.iter().filter_map(session_note).collect()
            }
        }
    }

    /// How `path`, and lines of it, are pointed at in what is typed for the
    /// agent, with a blank after it to go on typing from.
    pub fn reference(self, path: &Path, lines: Option<(usize, usize)>) -> String {
        match self {
            // `@src/main.rs#L12-18`, which Claude Code reads those lines from.
            Agent::Claude => {
                let lines = match lines {
                    Some((first, last)) if first == last => format!("#L{first}"),
                    Some((first, last)) => format!("#L{first}-{last}"),
                    None => String::new(),
                };
                format!("@{}{lines} ", path.display())
            }
        }
    }
}

/// `command` for a tab of its own: without what picks a conversation, which
/// goes to the first tab only.
pub fn unpicked(command: &[String]) -> Vec<String> {
    match Agent::of(command) {
        Some(agent) => agent.unpicked(command),
        None => command.to_vec(),
    }
}

/// Where Claude Code keeps its own files.
fn claude_dir() -> Option<PathBuf> {
    env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".claude")))
}

fn session_note(note: &serde_json::Value) -> Option<(u32, (String, PathBuf, Work))> {
    let pid = note.get("pid")?.as_u64()?;
    let id = note.get("sessionId")?.as_str()?;
    let dir = note.get("cwd")?.as_str()?;
    let work = match note.get("status").and_then(|status| status.as_str()) {
        Some("busy") => Work::Busy,
        Some("idle") => Work::Idle,
        // "waiting", and anything not known: not at work, nor at its prompt.
        _ => Work::Waiting,
    };
    Some((pid as u32, (id.to_string(), PathBuf::from(dir), work)))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(String::from).collect()
    }

    #[test]
    fn the_agent_is_known_by_its_program() {
        assert_eq!(
            Agent::of(&words("/usr/bin/claude --model opus")),
            Some(Agent::Claude)
        );
        assert_eq!(Agent::of(&words("fish")), None);
        assert_eq!(Agent::of(&[]), None);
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
        assert_eq!(picked("fish -c x"), words("fish -c x"));
        // A tab of its own is launched as its own, whatever the command picks.
        let launched =
            Agent::Claude.launch_with(&words("claude --resume abc"), Some("id"), |_| false);
        assert_eq!(launched, words("claude --session-id id"));
    }

    #[test]
    fn a_conversation_is_resumed_only_once_there_is_one() {
        let command = words("claude");
        let resumed = Agent::Claude.launch_with(&command, Some("abc"), |_| true);
        assert_eq!(resumed, words("claude --resume abc"));
        let started = Agent::Claude.launch_with(&command, Some("abc"), |_| false);
        assert_eq!(started, words("claude --session-id abc"));
        let picked = words("claude -c");
        assert_eq!(Agent::Claude.launch_with(&picked, None, |_| true), picked);
    }

    #[test]
    fn the_running_conversation_is_read_from_claude_codes_note() {
        let note = |status: &str| {
            let note = serde_json::json!(
                {"pid": 7, "sessionId": "abc", "cwd": "/work", "status": status}
            );
            session_note(&note)
        };
        let told = |work| Some((7, ("abc".to_string(), PathBuf::from("/work"), work)));
        assert_eq!(note("idle"), told(Work::Idle));
        assert_eq!(note("busy"), told(Work::Busy));
        // Asking whether it may run a command, it is not at its prompt.
        assert_eq!(note("waiting"), told(Work::Waiting));
        assert_eq!(session_note(&serde_json::json!({})), None);
    }

    #[test]
    fn lines_are_pointed_at_as_claude_code_reads_them() {
        let path = Path::new("src/main.rs");
        assert_eq!(
            Agent::Claude.reference(path, Some((3, 5))),
            "@src/main.rs#L3-5 "
        );
        assert_eq!(
            Agent::Claude.reference(path, Some((4, 4))),
            "@src/main.rs#L4 "
        );
        assert_eq!(Agent::Claude.reference(path, None), "@src/main.rs ");
    }
}

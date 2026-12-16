//! `:agents`: every tab, what its agent is doing, since when, and what it
//! said, as a buffer in the main window. Taken again while it is shown.
//! Below the tabs, the agents installed, to start one in a new tab.

use std::{
    collections::HashMap,
    env,
    ffi::OsStr,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::{
    app::{State, Tab},
    state::Session,
    theme::{ACTIVE_TAB, CHANGES, DIVIDER, INACTIVE_TAB},
};

/// Longest a tab's name is shown, as on the tab row.
const NAME: usize = 24;

/// Coding agents that run in a terminal: the name `:tabnew` takes, and the
/// command that starts each.
pub const KNOWN: &[(&str, &str)] = &[
    ("Claude", "claude"),
    ("Codex", "codex"),
    ("OpenCode", "opencode"),
];

/// A known agent's name as it is written, however its capitals were typed.
pub fn named(typed: &str) -> Option<&'static str> {
    let known = KNOWN.iter().map(|(name, _)| *name);
    known
        .into_iter()
        .find(|name| name.eq_ignore_ascii_case(typed))
}

/// The session an agent's hook speaks for, from the JSON it was given:
/// the agent by its name in `KNOWN`, from its command. An id is typed to a
/// shell to resume it, so only one of letters, digits, `-` and `_` is.
pub fn session(command: &str, json: &serde_json::Value) -> Option<Session> {
    let (agent, _) = KNOWN.iter().find(|(_, known)| *known == command)?;
    let id = ["session_id", "sessionID", "thread-id"]
        .iter()
        .find_map(|key| json[key].as_str())?;
    session_ok(id).then(|| Session {
        agent: agent.to_string(),
        id: id.to_string(),
    })
}

/// Whether `id` may be typed to a shell: letters, digits, `-` and `_`.
fn session_ok(id: &str) -> bool {
    let fits = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    !id.is_empty() && id.len() <= 100 && id.chars().all(fits)
}

/// What starts `agent` with `command`, and its session, if vilu chooses
/// it: OpenCode's hooks run apart from its tabs, so a tab cannot learn
/// it, yet it takes a session's id to make, as to resume.
pub fn begin(agent: &str, command: &str) -> (String, Option<Session>) {
    if agent != "OpenCode" {
        return (command.to_string(), None);
    }
    let id = new_id();
    let command = resume(agent, command, &id).unwrap_or_default();
    let agent = agent.to_string();
    (command, Some(Session { agent, id }))
}

/// A new id in OpenCode's form: `ses_`, the time, and chance.
fn new_id() -> String {
    use std::hash::{BuildHasher, RandomState};
    const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    // Each RandomState is seeded anew, which is chance enough here.
    let mut chance = RandomState::new().hash_one(now) as u128
        | (RandomState::new().hash_one(std::process::id()) as u128) << 64;
    let mut id = format!("ses_{:012x}", now.as_millis() & 0xffff_ffff_ffff);
    for _ in 0..14 {
        id.push(DIGITS[(chance % 62) as usize] as char);
        chance /= 62;
    }
    id
}

/// What resumes session `id` of `agent`, started with `command`.
pub fn resume(agent: &str, command: &str, id: &str) -> Option<String> {
    let how = match agent {
        "Claude" => "--resume",
        "Codex" => "resume",
        "OpenCode" => "--session",
        _ => return None,
    };
    Some(format!("{command} {how} {id}"))
}

/// An agent there is to start: its name, and its command.
pub type Start = (String, String);

/// The agents installed: those known whose command is on the PATH, in the
/// order above, then those the config names. The config's word wins, and
/// "" takes a known one away.
pub fn installed(config: &HashMap<String, String>) -> Vec<Start> {
    installed_in(&env::var_os("PATH").unwrap_or_default(), config)
}

/// As `installed`, with `path` for the PATH.
fn installed_in(path: &OsStr, config: &HashMap<String, String>) -> Vec<Start> {
    let on_path = |command: &str| {
        let program = command.split_whitespace().next().unwrap_or_default();
        !program.is_empty() && env::split_paths(path).any(|dir| runs(&dir.join(program)))
    };
    let mut starts: Vec<Start> = KNOWN
        .iter()
        .filter_map(|&(name, command)| match config.get(name) {
            Some(written) => Some((name, written.as_str())),
            None => on_path(command).then_some((name, command)),
        })
        .filter(|(_, command)| !command.is_empty())
        .map(|(name, command)| (name.to_string(), command.to_string()))
        .collect();
    let mut more: Vec<Start> = config
        .iter()
        .filter(|(name, command)| !command.is_empty() && !KNOWN.iter().any(|k| k.0 == *name))
        .map(|(name, command)| (name.clone(), command.clone()))
        .collect();
    more.sort();
    starts.extend(more);
    starts
}

/// Whether `file` is a program to run.
fn runs(file: &Path) -> bool {
    file.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

pub struct Agents {
    rows: Vec<Row>,
    /// The agents there are to start, listed below the tabs; `None` lists
    /// none, as `vilu ls` does.
    starts: Option<Vec<Start>>,
    /// Those of them whose hooks are not installed, and the word that
    /// installs each one's.
    without_hooks: Vec<(String, &'static str)>,
}

struct Row {
    tab: usize,
    number: usize,
    name: String,
    /// "working", "waiting", "done" or nothing, and for how long.
    state: &'static str,
    since: String,
    said: String,
}

impl Agents {
    /// The list as the tabs are now.
    pub fn of(tabs: &[Tab], starts: Option<Vec<Start>>) -> Agents {
        let now = Instant::now();
        let rows = tabs.iter().enumerate().map(|(at, tab)| {
            let state = state(tab);
            let since = match (state, tab.since) {
                ("", _) | (_, None) => String::new(),
                (_, Some(since)) => age(now.saturating_duration_since(since)),
            };
            Row {
                tab: tab.id,
                number: at + 1,
                name: tab.name.chars().take(NAME).collect(),
                state,
                since,
                said: tab.said.clone().unwrap_or_default(),
            }
        });
        Agents {
            rows: rows.collect(),
            starts,
            without_hooks: Vec::new(),
        }
    }

    /// The list, saying of these agents that their hooks are not installed.
    pub fn without_hooks(mut self, without_hooks: Vec<(String, &'static str)>) -> Agents {
        self.without_hooks = without_hooks;
        self
    }

    /// The same list, with the tabs as they are now.
    pub fn again(&mut self, tabs: &[Tab]) {
        let without_hooks = std::mem::take(&mut self.without_hooks);
        *self = Agents::of(tabs, self.starts.take()).without_hooks(without_hooks);
    }

    /// What a row says of its agent's hooks, if they are not installed.
    fn note(&self, name: &str) -> String {
        let without_hooks = self.without_hooks.iter().find(|(lacks, _)| lacks == name);
        without_hooks.map_or(String::new(), |(_, word)| {
            format!("   no hooks: vilu hooks install {word}")
        })
    }

    /// The tab on a row, which follows the heading.
    pub fn tab(&self, row: usize) -> Option<usize> {
        Some(self.rows.get(row.checked_sub(1)?)?.tab)
    }

    /// The name of the agent to start on a row, below the tabs, a blank
    /// row and a heading.
    pub fn start(&self, row: usize) -> Option<&str> {
        let at = row.checked_sub(self.rows.len() + 3)?;
        Some(&self.starts.as_ref()?.get(at)?.0)
    }

    /// The row of tab `id`.
    pub fn row_of(&self, id: usize) -> usize {
        self.rows
            .iter()
            .position(|row| row.tab == id)
            .map_or(0, |at| at + 1)
    }

    pub fn line_count(&self) -> usize {
        let starts = match &self.starts {
            None => 0,
            // A blank row, a heading, and one row each, or one saying none.
            Some(starts) => 2 + starts.len().max(1),
        };
        1 + self.rows.len() + starts
    }

    pub fn line_text(&self, row: usize) -> String {
        if row == 0 {
            return "agents".into();
        }
        if let Some(row) = self.rows.get(row - 1) {
            return self.pieces(row).concat().trim_end().to_string();
        }
        let Some(starts) = &self.starts else {
            return String::new();
        };
        match row - self.rows.len() {
            2 => "start one: :tabnew <name>".into(),
            3 if starts.is_empty() => "none found on the PATH; name one under [agents]".into(),
            at => match starts.get(at.wrapping_sub(3)) {
                Some((name, command)) => {
                    let width = starts.iter().map(|(name, _)| name.len()).max().unwrap_or(0);
                    format!("   {name:<width$}  {command}{}", self.note(name))
                }
                None => String::new(),
            },
        }
    }

    /// A row in columns, the names as wide as the widest.
    fn pieces(&self, row: &Row) -> [String; 4] {
        let width = self.rows.iter().map(|row| row.name.chars().count()).max();
        let width = width.unwrap_or(0);
        [
            format!("{:>2} {:<width$}  ", row.number, row.name),
            format!("{:<7} ", row.state),
            format!("{:>4}  ", row.since),
            row.said.clone(),
        ]
    }

    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let bold = Style::new().add_modifier(Modifier::BOLD);
        for (y, at) in (0..area.height).zip(top..self.line_count()) {
            let line = match at.checked_sub(1).and_then(|at| self.rows.get(at)) {
                None if at == 0 || at == self.rows.len() + 2 => {
                    Line::styled(self.line_text(at), bold)
                }
                None => match self.start(at) {
                    Some(name) => {
                        let text = self.line_text(at);
                        let (left, rest) = text.split_at(3 + name.len());
                        let (command, note) = rest.split_at(rest.len() - self.note(name).len());
                        Line::from(vec![
                            Span::styled(left.to_string(), bold.fg(ACTIVE_TAB)),
                            Span::styled(command.to_string(), Style::new().fg(INACTIVE_TAB)),
                            Span::styled(note.to_string(), Style::new().fg(CHANGES)),
                        ])
                    }
                    None => Line::styled(self.line_text(at), Style::new().fg(DIVIDER)),
                },
                Some(row) => {
                    let color = match row.state {
                        "working" => ACTIVE_TAB,
                        "" => INACTIVE_TAB,
                        _ => CHANGES,
                    };
                    let [tab, state, since, said] = self.pieces(row);
                    Line::from(vec![
                        Span::raw(tab),
                        Span::styled(state, bold.fg(color)),
                        Span::styled(since, Style::new().fg(DIVIDER)),
                        Span::raw(said),
                    ])
                }
            };
            buf.set_line(area.x, area.y + y, &line, area.width);
        }
    }
}

/// What a tab's agent is doing, in a word: done is a finish not yet seen.
pub fn state(tab: &Tab) -> &'static str {
    match tab.state {
        Some(State::Working) => "working",
        Some(State::Waiting) => "waiting",
        _ if tab.rang => "done",
        _ => "",
    }
}

/// How long, in the one unit that says it best.
pub fn age(time: Duration) -> String {
    match time.as_secs() {
        secs @ 0..60 => format!("{secs}s"),
        secs @ 60..3600 => format!("{}m", secs / 60),
        secs @ 3600..86400 => format!("{}h", secs / 3600),
        secs => format!("{}d", secs / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_installed_are_those_on_the_path_as_the_config_says() {
        let dir = env::temp_dir().join(format!("vilu-agents-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (program, mode) in [("codex", 0o755), ("claude", 0o755), ("opencode", 0o644)] {
            let file = dir.join(program);
            std::fs::write(&file, "").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let names = |config: &[(&str, &str)]| {
            let config = config.iter().map(|(a, b)| (a.to_string(), b.to_string()));
            installed_in(dir.as_os_str(), &config.collect())
                .into_iter()
                .map(|(name, command)| format!("{name}={command}"))
                .collect::<Vec<_>>()
        };
        // In the known order; a file that cannot run is not a program.
        assert_eq!(names(&[]), ["Claude=claude", "Codex=codex"]);
        assert_eq!(
            names(&[
                ("Codex", ""),
                ("Claude", "claude --model opus"),
                ("Mine", "mine")
            ]),
            ["Claude=claude --model opus", "Mine=mine"]
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_session_is_taken_from_a_hook_and_resumed_as_its_agent_does() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let claude = session("claude", &json(r#"{"session_id": "5e-1_a"}"#)).unwrap();
        assert_eq!(
            (claude.agent.as_str(), claude.id.as_str()),
            ("Claude", "5e-1_a")
        );
        let codex = session("codex", &json(r#"{"thread-id": "t1"}"#)).unwrap();
        assert_eq!(codex.agent, "Codex");
        // Typed to a shell: nothing else may be in it.
        assert!(session("claude", &json(r#"{"session_id": "a; rm -rf ~"}"#)).is_none());
        assert!(session("claude", &json(r#"{"session_id": ""}"#)).is_none());
        assert!(session("gemini", &json(r#"{"session_id": "a"}"#)).is_none());
        assert_eq!(
            resume("Claude", "claude --model opus", "a").unwrap(),
            "claude --model opus --resume a"
        );
        assert_eq!(resume("Codex", "codex", "a").unwrap(), "codex resume a");
        assert_eq!(
            resume("OpenCode", "opencode", "a").unwrap(),
            "opencode --session a"
        );
    }

    #[test]
    fn opencode_is_given_a_new_session_it_can_take() {
        let (command, session) = begin("OpenCode", "opencode");
        let id = session.unwrap().id;
        assert_eq!(command, format!("opencode --session {id}"));
        assert!(id.starts_with("ses_") && id.len() == 30 && session_ok(&id));
        assert_ne!(begin("OpenCode", "opencode").0, command);
        assert_eq!(begin("Claude", "claude"), ("claude".into(), None));
    }

    #[test]
    fn an_age_is_said_in_one_unit() {
        let age = |secs| age(Duration::from_secs(secs));
        assert_eq!(
            [age(5), age(125), age(7300), age(200_000)],
            ["5s", "2m", "2h", "2d"]
        );
    }
}

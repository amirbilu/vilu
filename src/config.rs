//! The keys and what they do: the ones built in, and the optional config
//! file that changes them and names text for the agent.

use std::{collections::HashMap, env, fs, path::PathBuf, time::SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{
    Deserialize,
    de::{IntoDeserializer, value::Error},
};

/// What a key can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Left,
    Down,
    Up,
    Right,
    LineStart,
    LineEnd,
    WordNext,
    WordBack,
    WordEnd,
    Top,
    Bottom,
    HalfPageDown,
    HalfPageUp,
    NextChange,
    PrevChange,
    NextTab,
    PrevTab,
    FocusLeft,
    FocusRight,
    /// From typing to the agent to Normal mode, and back.
    LeaveTyping,
    Type,
    Open,
    Parent,
    Back,
    SelectLines,
    Cancel,
    Yank,
    Put,
    Command,
    Search,
    SearchNext,
    SearchPrev,
}

/// What keys are bound to: an action, or a command as typed after `:`.
#[derive(Clone, Debug, PartialEq)]
pub enum Bind {
    Action(Action),
    Command(String),
}

/// Keys pressed in a row, and what they are bound to.
pub type Keymap = HashMap<Vec<KeyEvent>, Bind>;

#[derive(Debug)]
pub struct Config {
    /// The keys of Normal mode, and those that are not the agent's while
    /// typing to it.
    pub normal: Keymap,
    pub agent: Keymap,
    /// Text for the agent, by the name of the command that sends it.
    pub prompts: HashMap<String, String>,
}

/// A config as it is written: the built-in one, or the user's file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    /// The key in `Ctrl-w`'s place while typing to the agent, as vim's
    /// option of this name.
    termwinkey: Option<String>,
    #[serde(default)]
    normal: HashMap<String, String>,
    #[serde(default)]
    agent: HashMap<String, String>,
    #[serde(default)]
    prompts: HashMap<String, String>,
}

impl Default for Config {
    /// The keys built in.
    fn default() -> Config {
        let mut config = Config {
            normal: Keymap::new(),
            agent: Keymap::new(),
            prompts: HashMap::new(),
        };
        let built_in = config.add(include_str!("keys.toml"));
        built_in.expect("the built-in keys are well written");
        config
    }
}

impl Config {
    /// Lay what is written in `text` over this config.
    fn add(&mut self, text: &str) -> Result<(), String> {
        let written: Written = toml::from_str(text).map_err(|err| {
            let message = err.message().to_string();
            message.lines().next().unwrap_or_default().to_string()
        })?;
        for (map, written) in [
            (&mut self.normal, written.normal),
            (&mut self.agent, written.agent),
        ] {
            for (from, to) in &written {
                let from = keys(from)?;
                match to.as_str() {
                    "" => drop(map.remove(&from)),
                    _ if from.is_empty() => return Err("a binding needs a key".into()),
                    to => drop(map.insert(from, bind(to)?)),
                }
            }
        }
        self.prompts.extend(written.prompts);
        // The window key of typing moves as one, whatever is bound after it.
        if let Some(key) = &written.termwinkey {
            let [key] = keys(key)?[..] else {
                return Err(format!("{key} is not one key"));
            };
            let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
            let moved = self.agent.drain().map(|(mut keys, bind)| {
                if keys[0] == ctrl_w {
                    keys[0] = key;
                }
                (keys, bind)
            });
            self.agent = moved.collect();
        }
        Ok(())
    }
}

/// Where the config is: `$XDG_CONFIG_HOME/vilu/config.toml`, or under
/// `~/.config`.
fn file() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".config")))?;
    Some(base.join("vilu").join("config.toml"))
}

/// When the file was last written, to tell that it has been since.
pub fn modified() -> Option<SystemTime> {
    fs::metadata(file()?).ok()?.modified().ok()
}

/// The built-in keys with the file's changes, or as they are with no file.
pub fn load() -> Result<Config, String> {
    let text = file().and_then(|file| fs::read_to_string(file).ok());
    with(&text.unwrap_or_default()).map_err(|err| format!("config.toml: {err}"))
}

/// The built-in keys with the changes written in `text`.
pub fn with(text: &str) -> Result<Config, String> {
    let mut config = Config::default();
    config.add(text).map(|()| config)
}

/// What is written for a key: `:` and a command, or an action's name.
fn bind(text: &str) -> Result<Bind, String> {
    if let Some(command) = text.strip_prefix(':') {
        return Ok(Bind::Command(command.to_string()));
    }
    let action: Result<Action, Error> = Action::deserialize(text.into_deserializer());
    let action = action.map_err(|_| format!("{text} is not an action"))?;
    Ok(Bind::Action(action))
}

/// The keys written in vim's notation: `<C-w>N`, `gg`, `<CR>`.
pub fn keys(text: &str) -> Result<Vec<KeyEvent>, String> {
    let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
    let mut keys = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c != '<' {
            keys.push(plain(KeyCode::Char(c)));
            rest = &rest[c.len_utf8()..];
            continue;
        }
        let Some((name, after)) = rest[1..].split_once('>') else {
            return Err(format!("{text} has a < without its >; < itself is <lt>"));
        };
        rest = after;
        let lower = name.to_lowercase();
        let mut letters = lower.strip_prefix("c-").unwrap_or_default().chars();
        keys.push(match (lower.as_str(), letters.next(), letters.next()) {
            (_, Some(c), None) => KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
            ("cr" | "enter" | "return", ..) => plain(KeyCode::Enter),
            ("esc", ..) => plain(KeyCode::Esc),
            ("space", ..) => plain(KeyCode::Char(' ')),
            ("tab", ..) => plain(KeyCode::Tab),
            ("bs", ..) => plain(KeyCode::Backspace),
            ("up", ..) => plain(KeyCode::Up),
            ("down", ..) => plain(KeyCode::Down),
            ("left", ..) => plain(KeyCode::Left),
            ("right", ..) => plain(KeyCode::Right),
            ("lt", ..) => plain(KeyCode::Char('<')),
            _ => return Err(format!("<{name}> is not a key")),
        });
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn typed(text: &str) -> Vec<KeyEvent> {
        let keys = text.chars().map(|c| KeyEvent::from(KeyCode::Char(c)));
        keys.collect()
    }

    #[test]
    fn keys_are_written_as_in_vim() {
        assert_eq!(keys("<C-w>N").unwrap(), [ctrl('w'), typed("N")[0]]);
        assert_eq!(keys("gg").unwrap(), typed("gg"));
        assert_eq!(keys("<lt><Space>").unwrap(), typed("< "));
        let enter = KeyEvent::from(KeyCode::Enter);
        assert_eq!(keys("<Esc><c-A><CR>").unwrap()[1..], [ctrl('a'), enter]);
        assert_eq!(
            keys("<C-").unwrap_err(),
            "<C- has a < without its >; < itself is <lt>"
        );
        assert_eq!(keys("<Nope>").unwrap_err(), "<Nope> is not a key");
    }

    #[test]
    fn the_keys_built_in_are_all_there() {
        let config = Config::default();
        let action = |map: &Keymap, keys: &str| match &map[&super::keys(keys).unwrap()] {
            Bind::Action(action) => *action,
            Bind::Command(_) => panic!("{keys} is a command"),
        };
        assert_eq!(action(&config.normal, "gg"), Action::Top);
        assert_eq!(action(&config.normal, "<C-w>l"), Action::FocusRight);
        assert_eq!(action(&config.normal, "<CR>"), Action::Open);
        assert_eq!(action(&config.agent, "<C-w>N"), Action::LeaveTyping);
        assert_eq!(config.prompts["commit"], "Commit and push.");
    }

    #[test]
    fn a_config_changes_the_keys_one_by_one() {
        let text = "[normal]\no = \"open\"\n\"<Space>c\" = \":commit\"\n\"<C-o>\" = \"\"\n\
                    [agent]\n\"<C-n>\" = \"leave_typing\"\n[prompts]\nreview = \"Review it.\"\n";
        let config = with(text).unwrap();
        assert_eq!(config.normal[&typed("o")], Bind::Action(Action::Open));
        assert_eq!(config.normal[&typed(" c")], Bind::Command("commit".into()));
        assert!(!config.normal.contains_key(&vec![ctrl('o')]));
        assert_eq!(
            config.agent[&vec![ctrl('n')]],
            Bind::Action(Action::LeaveTyping)
        );
        // What it does not mention is as it was.
        assert_eq!(config.normal[&typed("j")], Bind::Action(Action::Down));
        assert_eq!(config.prompts["review"], "Review it.");
        assert_eq!(config.prompts["commit"], "Commit and push.");
    }

    #[test]
    fn the_window_key_of_typing_moves_as_one() {
        let config = with("termwinkey = \"<C-a>\"\n[agent]\n\"<C-w>gt\" = \"next_tab\"").unwrap();
        let after = |key: KeyEvent, rest: &str| [vec![key], typed(rest)].concat();
        assert_eq!(
            config.agent[&after(ctrl('a'), "N")],
            Bind::Action(Action::LeaveTyping)
        );
        assert_eq!(
            config.agent[&after(ctrl('a'), "gt")],
            Bind::Action(Action::NextTab)
        );
        assert!(!config.agent.contains_key(&after(ctrl('w'), "N")));
        // In Normal mode Ctrl-w is Ctrl-w, as in vim.
        assert!(config.normal.contains_key(&after(ctrl('w'), "l")));
    }

    #[test]
    fn what_a_config_gets_wrong_is_said() {
        let wrong = |text: &str| with(text).unwrap_err();
        assert!(wrong("termwinky = \"x\"").contains("termwinky"));
        assert_eq!(wrong("[normal]\no = \"opn\""), "opn is not an action");
        assert_eq!(
            wrong("[normal]\n\"<F99>\" = \"open\""),
            "<F99> is not a key"
        );
        assert_eq!(wrong("termwinkey = \"gg\""), "gg is not one key");
        assert!(with("[normal").is_err());
        assert!(with("").is_ok());
    }
}

//! The keys and what they do: the ones built in, and the optional config
//! file that changes them and names text for the program in a tab.

use std::{collections::HashMap, env, fs, path::PathBuf, time::SystemTime};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{
    Deserialize,
    de::{IntoDeserializer, value::Error},
};

/// What a key can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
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
    PageDown,
    PageUp,
    ParagraphNext,
    ParagraphBack,
    /// To the first, middle or last row in the window.
    ScreenTop,
    ScreenMiddle,
    ScreenBottom,
    /// The text moved so the cursor's row is first, in the middle or last.
    ScrollTop,
    ScrollCenter,
    ScrollBottom,
    FirstNonBlank,
    NextChange,
    PrevChange,
    NextTab,
    PrevTab,
    FocusLeft,
    FocusRight,
    /// From the main window to the side column, or back.
    OtherWindow,
    CloseSide,
    Detach,
    /// From TERMINAL mode to Normal mode.
    LeaveTyping,
    /// The window key itself, for the program.
    SendWindowKey,
    Type,
    Open,
    Parent,
    Back,
    SelectLines,
    Cancel,
    Yank,
    /// The cursor's line, or with a count that many.
    YankLine,
    Put,
    Command,
    Search,
    SearchBack,
    /// For the word under the cursor.
    SearchWord,
    SearchWordBack,
    SearchNext,
    SearchPrev,
    Redraw,
    /// To the next tab whose agent needs you.
    NextWaiting,
    PrevWaiting,
}

/// What keys are bound to: an action, or a command as typed after `:`.
#[derive(Clone, Debug, PartialEq)]
pub enum Bind {
    Act(Act),
    Command(String),
}

/// Keys pressed in a row, and what they are bound to.
pub type Keymap = HashMap<Vec<KeyEvent>, Bind>;

#[derive(Debug)]
pub struct Config {
    /// The keys of Normal mode, and those of TERMINAL mode that are not the
    /// program's.
    pub normal: Keymap,
    pub terminal: Keymap,
    /// The key in Ctrl-w's place in TERMINAL mode.
    pub window_key: KeyEvent,
    /// Text for the program, by the name of the command that types it.
    pub prompts: HashMap<String, String>,
    /// Agents by the name `:tabnew` takes, and the command that starts
    /// each; "" takes a known one away.
    pub agents: HashMap<String, String>,
}

/// A config as it is written: the built-in one, or the user's file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    /// The key in Ctrl-w's place in TERMINAL mode, as vim's option of this
    /// name.
    termwinkey: Option<String>,
    #[serde(default)]
    normal: HashMap<String, String>,
    #[serde(default)]
    terminal: HashMap<String, String>,
    #[serde(default)]
    prompts: HashMap<String, String>,
    #[serde(default)]
    agents: HashMap<String, String>,
}

impl Default for Config {
    /// The keys built in.
    fn default() -> Config {
        let mut config = Config {
            normal: Keymap::new(),
            terminal: Keymap::new(),
            window_key: ctrl_w(),
            prompts: HashMap::new(),
            agents: HashMap::new(),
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
            let message = err.message().lines().next().unwrap_or_default();
            // The span is where in `text` it went wrong; say which line.
            let line = err
                .span()
                .map(|span| text[..span.start].matches('\n').count() + 1);
            match line {
                Some(line) => format!("line {line}: {message}"),
                None => message.to_string(),
            }
        })?;
        for (map, written) in [
            (&mut self.normal, written.normal),
            (&mut self.terminal, written.terminal),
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
        for (what, names) in [("prompt", &written.prompts), ("agent", &written.agents)] {
            if let Some(name) = names
                .keys()
                .find(|name| !name.starts_with(|c: char| c.is_ascii_uppercase()))
            {
                return Err(format!(
                    "{what} {name}: a name starts with a capital letter"
                ));
            }
        }
        self.agents.extend(written.agents);
        self.prompts.extend(written.prompts);
        // The window key of TERMINAL mode moves as one, wherever it is in
        // the keys bound: `<C-w><C-w>` becomes `<C-a><C-a>`.
        if let Some(key) = &written.termwinkey {
            let [key] = keys(key)?[..] else {
                return Err(format!("{key} is not one key"));
            };
            self.window_key = key;
            let moved = self.terminal.drain().map(|(mut keys, bind)| {
                for pressed in keys.iter_mut().filter(|pressed| **pressed == ctrl_w()) {
                    *pressed = key;
                }
                (keys, bind)
            });
            self.terminal = moved.collect();
        }
        Ok(())
    }
}

fn ctrl_w() -> KeyEvent {
    KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)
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
    let act: Result<Act, Error> = Act::deserialize(text.into_deserializer());
    let act = act.map_err(|_| format!("{text} is not an action"))?;
    Ok(Bind::Act(act))
}

/// The key as it is compared with one written in the config: a character
/// says by itself whether Shift was held, and Ctrl-\ arrives as Ctrl-4,
/// which is the same byte.
pub fn normal(key: KeyEvent) -> KeyEvent {
    let shift = match key.code {
        KeyCode::Char(_) => KeyModifiers::SHIFT,
        _ => KeyModifiers::NONE,
    };
    let code = match key.code {
        KeyCode::Char('4') if key.modifiers.contains(KeyModifiers::CONTROL) => KeyCode::Char('\\'),
        code => code,
    };
    KeyEvent::new(code, key.modifiers - shift)
}

/// How vim's showcmd writes a key: `^W`, `g`.
pub fn mark(key: &KeyEvent) -> String {
    match key.code {
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
            format!("^{}", c.to_ascii_uppercase())
        }
        KeyCode::Char(c) => c.to_string(),
        _ => String::new(),
    }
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
            ("home", ..) => plain(KeyCode::Home),
            ("end", ..) => plain(KeyCode::End),
            ("pageup", ..) => plain(KeyCode::PageUp),
            ("pagedown", ..) => plain(KeyCode::PageDown),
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
        let act = |map: &Keymap, keys: &str| match &map[&super::keys(keys).unwrap()] {
            Bind::Act(act) => *act,
            Bind::Command(_) => panic!("{keys} is a command"),
        };
        assert_eq!(act(&config.normal, "gg"), Act::Top);
        assert_eq!(act(&config.normal, "<C-w>l"), Act::FocusRight);
        assert_eq!(act(&config.normal, "<CR>"), Act::Open);
        assert_eq!(act(&config.terminal, "<C-w>N"), Act::LeaveTyping);
        assert!(config.prompts.is_empty());
    }

    #[test]
    fn a_config_changes_the_keys_one_by_one() {
        let text = "[normal]\no = \"open\"\n\"<Space>r\" = \":Review\"\n\"<C-o>\" = \"\"\n\
                    [terminal]\n\"<C-n>\" = \"leave_typing\"\n[prompts]\nReview = \"Review it.\"\n";
        let config = with(text).unwrap();
        assert_eq!(config.normal[&typed("o")], Bind::Act(Act::Open));
        assert_eq!(config.normal[&typed(" r")], Bind::Command("Review".into()));
        assert!(!config.normal.contains_key(&vec![ctrl('o')]));
        assert_eq!(
            config.terminal[&vec![ctrl('n')]],
            Bind::Act(Act::LeaveTyping)
        );
        // What it does not mention is as it was.
        assert_eq!(config.normal[&typed("j")], Bind::Act(Act::Down));
        assert_eq!(config.prompts["Review"], "Review it.");
    }

    #[test]
    fn the_window_key_of_terminal_mode_moves_as_one() {
        let config =
            with("termwinkey = \"<C-a>\"\n[terminal]\n\"<C-w>gt\" = \"next_tab\"").unwrap();
        let after = |key: KeyEvent, rest: &str| [vec![key], typed(rest)].concat();
        assert_eq!(config.window_key, ctrl('a'));
        assert_eq!(
            config.terminal[&after(ctrl('a'), "N")],
            Bind::Act(Act::LeaveTyping)
        );
        assert_eq!(
            config.terminal[&after(ctrl('a'), "gt")],
            Bind::Act(Act::NextTab)
        );
        assert_eq!(
            config.terminal[&after(ctrl('a'), ".")],
            Bind::Act(Act::SendWindowKey)
        );
        assert_eq!(
            config.terminal[&vec![ctrl('a'), ctrl('a')]],
            Bind::Act(Act::OtherWindow)
        );
        assert!(!config.terminal.contains_key(&after(ctrl('w'), "N")));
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
        assert_eq!(
            wrong("[prompts]\nreview = \"Review it.\""),
            "prompt review: a name starts with a capital letter"
        );
        assert!(with("[normal").is_err());
        assert!(wrong("\n[nromal]\n").starts_with("line 2: "));
        assert!(with("").is_ok());
    }
}

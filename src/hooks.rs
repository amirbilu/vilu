//! `vilu hooks install|uninstall`: an agent's hooks, set to say what it is
//! doing with `vilu hook`. Each install adds what is missing and leaves the
//! rest of the file as it was; a second does nothing. Uninstalling takes
//! out vilu's, and only vilu's.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use crate::Result;

/// What a hook runs: found on the PATH, as the hooks run in any folder.
/// The agent's name and its state follow.
const COMMAND: &str = "vilu hook";
/// What the hooks ran before they said which agent and its session.
const OLD: [&str; 2] = ["vilu2 set-state ", "vilu set-state "];

/// Claude Code's hooks, and the state each says. Waiting is a question or a
/// permission to give; after it, the next tool says it is working again.
/// Each tool says what it does, before and after.
/// A session that starts says its id, to resume after a restart. A turn
/// stopped with Esc, or by an error, ends without Stop.
const CLAUDE: [(&str, &str); 8] = [
    ("SessionStart", "start"),
    ("UserPromptSubmit", "working"),
    ("PreToolUse", "working"),
    ("PostToolUse", "working"),
    ("Notification", "waiting"),
    ("Stop", "done"),
    ("Interrupt", "done"),
    ("StopFailure", "done"),
];

/// Codex's hooks, as Claude Code's.
const CODEX: [(&str, &str); 7] = [
    ("SessionStart", "start"),
    ("UserPromptSubmit", "working"),
    ("PreToolUse", "working"),
    ("PostToolUse", "working"),
    ("PermissionRequest", "waiting"),
    ("Stop", "done"),
    ("Interrupt", "done"),
];

/// What `install-hooks codex` once put in config.toml, which the hooks
/// now do in its place.
const NOTIFY: [&str; 2] = [
    r#"notify = ["vilu", "set-state", "done"]"#,
    r#"notify = ["vilu2", "set-state", "done"]"#,
];

/// Install the hooks of `agent`, saying what was done.
pub fn install(agent: Option<&str>) -> Result {
    match agent {
        // Each tab hands it vilu's hooks, in a plugin: none go in its
        // settings. Those put there before run as well, which is harmless.
        Some("claude") => {
            println!(
                "vilu: claude needs no hooks installed: started in a vilu tab, \
                 it is given vilu's own"
            );
            let file = home("CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json");
            if hooks(&read(&file)?, "claude", &CLAUDE)?.is_none() {
                println!(
                    "vilu: those installed before are in {}; \
                     vilu hooks uninstall claude takes them out",
                    file.display()
                );
            }
            return Ok(());
        }
        Some("codex") => {
            let dir = home("CODEX_HOME", ".codex")?;
            let file = dir.join("hooks.json");
            update(&file, hooks(&read(&file)?, "codex", &CODEX)?)?;
            let config = dir.join("config.toml");
            if let Some(text) = without_notify(&read(&config)?) {
                write(&config, &text)?;
                println!(
                    "vilu: notify taken out of {}: the hooks do it",
                    config.display()
                );
            }
            println!("vilu: codex asks you to trust new hooks once, before they run");
        }
        // Its plugins run in a server of its own, apart from the tab.
        Some("opencode") => {
            println!(
                "vilu: opencode needs no hooks: started with :tabnew OpenCode, \
                 it is resumed after a restart"
            );
            return Ok(());
        }
        _ => return Err("hooks install codex (claude and opencode need none)".into()),
    }
    if !on_path() {
        println!("vilu: the hooks run `vilu`, which is not on your PATH yet");
    }
    Ok(())
}

/// Where the Claude Code plugin that carries vilu's hooks is kept:
/// `$XDG_STATE_HOME/vilu/claude-plugin`, else under `~/.local/state`.
pub fn plugin_dir() -> Option<PathBuf> {
    Some(crate::state::folder()?.join("claude-plugin"))
}

/// Write the plugin that gives a Claude Code started in a tab vilu's hooks,
/// with no word in the user's settings: tabs name it in
/// `CLAUDE_CODE_PLUGIN_DIRS`. Its hooks run this binary, wherever it is.
pub fn write_plugin(dir: &Path) -> Result {
    let exe = env::current_exe()?;
    let exe = format!("'{}'", exe.to_string_lossy().replace('\'', r"'\''"));
    let mut hooks = Map::new();
    for (event, state) in CLAUDE {
        let command = format!("{exe} hook claude {state}");
        hooks.insert(
            event.into(),
            json!([{ "hooks": [{ "type": "command", "command": command }] }]),
        );
    }
    let manifest = json!({
        "name": "vilu",
        "version": env!("CARGO_PKG_VERSION"),
        "description": "Tells vilu what Claude Code is doing in its tab.",
    });
    for (file, value) in [
        (".claude-plugin/plugin.json", manifest),
        ("hooks/hooks.json", json!({ "hooks": hooks })),
    ] {
        let text = serde_json::to_string_pretty(&value)? + "\n";
        let file = dir.join(file);
        if read(&file)? != text {
            write(&file, &text)?;
        }
    }
    Ok(())
}

/// `CLAUDE_CODE_PLUGIN_DIRS` as a tab has it: the plugins named in
/// `before`, then vilu's, once.
pub fn plugin_dirs(before: Option<&str>, dir: &Path) -> String {
    let dir = dir.to_string_lossy();
    let mut dirs: Vec<&str> = before
        .unwrap_or_default()
        .split(':')
        .filter(|other| !other.is_empty() && *other != dir)
        .collect();
    dirs.push(&dir);
    dirs.join(":")
}

/// Of the agents there are to start, those whose hooks are not installed:
/// each one's name, and the word `vilu hooks install` takes for it. An
/// agent that needs none, or whose file cannot be read, is not among them.
pub fn without_hooks(starts: &[crate::agents::Start]) -> Vec<(String, &'static str)> {
    let lacks = |word: &str| {
        let (file, events) = match word {
            "claude" => (
                home("CLAUDE_CONFIG_DIR", ".claude").map(|dir| dir.join("settings.json")),
                &CLAUDE[..],
            ),
            _ => (
                home("CODEX_HOME", ".codex").map(|dir| dir.join("hooks.json")),
                &CODEX[..],
            ),
        };
        let text = file.and_then(|file| read(&file));
        text.is_ok_and(|text| matches!(hooks(&text, word, events), Ok(Some(_))))
    };
    // Claude Code is given its hooks in each tab, by the plugin.
    let known = [("Codex", "codex")];
    starts
        .iter()
        .filter_map(|(name, _)| known.iter().find(|(known, _)| known == name))
        .filter(|(_, word)| lacks(word))
        .map(|(name, word)| (name.to_string(), *word))
        .collect()
}

/// What to say of an agent whose hooks are not installed.
pub fn note(name: &str, word: &str) -> String {
    format!(
        "{name} has no hooks, so its tab cannot say when it needs you: vilu hooks install {word}"
    )
}

/// Take vilu's hooks out of `agent`'s files, saying what was done.
pub fn uninstall(agent: Option<&str>) -> Result {
    let files = match agent {
        Some("claude") => vec![home("CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json")],
        Some("codex") => {
            let dir = home("CODEX_HOME", ".codex")?;
            let config = dir.join("config.toml");
            if let Some(text) = without_notify(&read(&config)?) {
                write(&config, &text)?;
                println!("vilu: notify taken out of {}", config.display());
            }
            vec![dir.join("hooks.json")]
        }
        Some("opencode") => {
            println!("vilu: opencode has no hooks of vilu's");
            return Ok(());
        }
        _ => return Err("hooks uninstall claude, codex or opencode".into()),
    };
    for file in files {
        match unhooked(&read(&file)?)? {
            Some(text) => {
                write(&file, &text)?;
                println!("vilu: hooks taken out of {}", file.display());
            }
            None => println!("vilu: no hooks of vilu's in {}", file.display()),
        }
    }
    Ok(())
}

/// Whether a hook's command is vilu's, by any name it has had.
fn is_ours(command: &str) -> bool {
    command.contains(COMMAND) || OLD.iter().any(|old| command.contains(old.trim_end()))
}

/// An agent's JSON without vilu's hooks, or `None` with none there. A group
/// left with no hooks goes, and an event left with no groups.
fn unhooked(text: &str) -> Result<Option<String>> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut settings: Value = serde_json::from_str(text).map_err(|err| format!("hooks: {err}"))?;
    let Some(hooks) = settings["hooks"].as_object_mut() else {
        return Ok(None);
    };
    let mut changed = false;
    for groups in hooks.values_mut().filter_map(Value::as_array_mut) {
        for group in groups.iter_mut() {
            if let Some(list) = group["hooks"].as_array_mut() {
                let before = list.len();
                list.retain(|hook| !hook["command"].as_str().is_some_and(is_ours));
                changed |= list.len() != before;
            }
        }
        groups.retain(|group| !group["hooks"].as_array().is_some_and(Vec::is_empty));
    }
    hooks.retain(|_, groups| !groups.as_array().is_some_and(Vec::is_empty));
    let text = serde_json::to_string_pretty(&settings)? + "\n";
    Ok(changed.then_some(text))
}

/// Write `file` anew if there is something new for it, and say which.
fn update(file: &Path, changed: Option<String>) -> Result {
    match changed {
        Some(text) => {
            write(file, &text)?;
            println!("vilu: hooks installed in {}", file.display());
        }
        None => println!("vilu: the hooks are in {} already", file.display()),
    }
    Ok(())
}

/// An agent's folder: the one its variable names, or `~/{default}`.
pub(crate) fn home(variable: &str, default: &str) -> Result<PathBuf> {
    if let Some(dir) = env::var_os(variable).filter(|dir| !dir.is_empty()) {
        return Ok(dir.into());
    }
    let home = env::var_os("HOME").ok_or("no HOME")?;
    Ok(Path::new(&home).join(default))
}

/// The file's text; none there yet is empty.
fn read(file: &Path) -> Result<String> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(err) => Err(format!("{}: {err}", file.display()).into()),
    }
}

/// Written whole or not at all, beside it first; its folder made if new.
pub(crate) fn write(file: &Path, text: &str) -> Result {
    // A file kept elsewhere through a link stays there, and the link too.
    let file = &fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    let new = file.with_extension("vilu-new");
    fs::write(&new, text)?;
    // A file that was there keeps its permissions.
    if let Ok(meta) = fs::metadata(file) {
        fs::set_permissions(&new, meta.permissions())?;
    }
    fs::rename(&new, file)?;
    Ok(())
}

fn on_path() -> bool {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path).any(|dir| dir.join("vilu").is_file())
}

/// An agent's JSON with its hooks added, or `None` with all there: Claude
/// Code's settings.json, or Codex's hooks.json, which are alike. A hook of
/// vilu's already there for an event, by whatever path, counts.
fn hooks(text: &str, agent: &str, events: &[(&str, &str)]) -> Result<Option<String>> {
    // Hooks from before say no agent: they are this one's.
    let ours = format!("{COMMAND} {agent} ");
    let renamed = OLD
        .iter()
        .fold(text.to_string(), |text, old| text.replace(old, &ours));
    let mut changed = renamed != text;
    let mut settings: Value = match renamed.trim() {
        "" => json!({}),
        text => serde_json::from_str(text).map_err(|err| format!("{agent}'s hooks: {err}"))?,
    };
    let Some(settings_map) = settings.as_object_mut() else {
        return Err(format!("{agent}'s hooks: not an object").into());
    };
    let hooks = settings_map
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("hooks is not an object")?;
    for (event, state) in events {
        let groups = hooks
            .entry(*event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("hooks.{event} is not a list"))?;
        let has = |group: &Value| {
            let commands = group["hooks"].as_array().into_iter().flatten();
            commands
                .filter_map(|hook| hook["command"].as_str())
                .any(|command| command.contains(&ours))
        };
        if !groups.iter().any(has) {
            let command = format!("{ours}{state}");
            groups.push(json!({ "hooks": [{ "type": "command", "command": command }] }));
            changed = true;
        }
    }
    let text = serde_json::to_string_pretty(&settings)? + "\n";
    Ok(changed.then_some(text))
}

/// Codex's config without the `notify` vilu once put there, if it is.
fn without_notify(text: &str) -> Option<String> {
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !NOTIFY.contains(&line.trim()))
        .collect();
    (kept.len() != text.lines().count()).then(|| kept.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plugin_carries_claudes_hooks_and_is_named_once() {
        let dir = std::env::temp_dir().join(format!("vilu-plugin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        write_plugin(&dir).unwrap();
        let manifest = read(&dir.join(".claude-plugin/plugin.json")).unwrap();
        assert!(manifest.contains("\"name\": \"vilu\""), "{manifest}");
        let hooks: Value =
            serde_json::from_str(&read(&dir.join("hooks/hooks.json")).unwrap()).unwrap();
        for (event, state) in CLAUDE {
            let command = hooks["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            assert!(command.starts_with('\''), "{command}");
            assert!(
                command.ends_with(&format!(" hook claude {state}")),
                "{command}"
            );
        }
        // A second write changes nothing.
        write_plugin(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        let ours = Path::new("/state/vilu/claude-plugin");
        assert_eq!(plugin_dirs(None, ours), "/state/vilu/claude-plugin");
        assert_eq!(
            plugin_dirs(Some("/a:/state/vilu/claude-plugin::/b"), ours),
            "/a:/b:/state/vilu/claude-plugin"
        );
    }

    #[test]
    fn hooks_from_before_say_their_agent() {
        let old = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "vilu2 set-state done"}]}]}}"#;
        let text = hooks(old, "claude", &CLAUDE).unwrap().unwrap();
        assert!(!text.contains("set-state") && text.contains("\"vilu hook claude done\""));
        let settings: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(settings["hooks"]["Stop"].as_array().unwrap().len(), 1);
        let config = "model = \"o3\"\nnotify = [\"vilu\", \"set-state\", \"done\"]\n";
        assert_eq!(without_notify(config).unwrap(), "model = \"o3\"\n");
        assert_eq!(without_notify("notify = [\"say\"]\n"), None);
    }

    #[test]
    fn an_agent_gets_the_hooks_it_lacks_and_keeps_its_own() {
        let mine = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}}"#;
        let text = hooks(mine, "claude", &CLAUDE).unwrap().unwrap();
        let settings: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(settings["model"], "opus");
        let stop = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
        assert_eq!(stop[1]["hooks"][0]["command"], "vilu hook claude done");
        let start = &settings["hooks"]["SessionStart"][0]["hooks"][0]["command"];
        assert_eq!(start, "vilu hook claude start");
        // Once is enough; by another path, too.
        assert_eq!(hooks(&text, "claude", &CLAUDE).unwrap(), None);
        let elsewhere = text.replace("\"vilu hook", "\"/opt/vilu hook");
        assert_eq!(hooks(&elsewhere, "claude", &CLAUDE).unwrap(), None);
        // Codex's, from nothing; not from something that is not hooks.
        let codex = hooks("", "codex", &CODEX).unwrap().unwrap();
        assert!(codex.contains("\"vilu hook codex waiting\""));
        assert!(hooks("[1]", "claude", &CLAUDE).is_err());
        assert!(hooks("{nope", "claude", &CLAUDE).is_err());
    }

    #[test]
    fn uninstalling_takes_out_vilus_hooks_and_only_those() {
        let mine = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}}"#;
        let installed = hooks(mine, "claude", &CLAUDE).unwrap().unwrap();
        let old = installed.replace("vilu hook claude start", "vilu set-state working");
        let text = unhooked(&old).unwrap().unwrap();
        let settings: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(settings["model"], "opus");
        let hooks = settings["hooks"].as_object().unwrap();
        assert_eq!(hooks.keys().collect::<Vec<_>>(), ["Stop"]);
        assert_eq!(hooks["Stop"][0]["hooks"][0]["command"], "say done");
        assert_eq!(unhooked(&text).unwrap(), None);
        assert_eq!(unhooked("").unwrap(), None);
    }

    #[test]
    fn a_linked_file_is_written_where_it_is_kept() {
        let root = crate::tree::tests::fixture("hooks-link");
        let (kept, link) = (root.join("kept.json"), root.join("settings.json"));
        fs::write(&kept, "{}").unwrap();
        std::os::unix::fs::symlink(&kept, &link).unwrap();
        write(&link, "new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&kept).unwrap(), "new");
        fs::remove_dir_all(&root).unwrap();
    }
}

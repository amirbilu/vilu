//! `vilu install-hooks`: an agent's hooks, set to say what it is doing
//! with `vilu set-state`. Each install adds what is missing and leaves the
//! rest of the file as it was; a second does nothing.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};

use crate::Result;

/// What a hook runs: found on the PATH, as the hooks run in any folder.
const COMMAND: &str = "vilu set-state";
/// What the hooks ran when vilu was called vilu2.
const OLD: &str = "vilu2 set-state";

/// Claude Code's hooks, and the state each says. Waiting is a question or a
/// permission to give; after it, the next tool says it is working again.
const CLAUDE: [(&str, &str); 4] = [
    ("UserPromptSubmit", "working"),
    ("PostToolUse", "working"),
    ("Notification", "waiting"),
    ("Stop", "done"),
];

/// Codex runs its `notify` program when a turn ends, with what happened as
/// one more argument, which `set-state` leaves alone.
const CODEX: &str = r#"notify = ["vilu", "set-state", "done"]"#;

/// Install the hooks of `agent`, saying what was done.
pub fn install(agent: Option<&str>) -> Result {
    let (file, changed) = match agent {
        Some("claude") => {
            let file = home("CLAUDE_CONFIG_DIR", ".claude")?.join("settings.json");
            let changed = claude(&read(&file)?)?;
            (file, changed)
        }
        Some("codex") => {
            let file = home("CODEX_HOME", ".codex")?.join("config.toml");
            let changed = codex(&read(&file)?)?;
            (file, changed)
        }
        _ => return Err("install-hooks claude, or install-hooks codex".into()),
    };
    match changed {
        Some(text) => {
            write(&file, &text)?;
            println!("vilu: hooks installed in {}", file.display());
        }
        None => println!("vilu: the hooks are in {} already", file.display()),
    }
    if !on_path() {
        println!("vilu: the hooks run `vilu`, which is not on your PATH yet");
    }
    Ok(())
}

/// An agent's folder: the one its variable names, or `~/{default}`.
fn home(variable: &str, default: &str) -> Result<PathBuf> {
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
fn write(file: &Path, text: &str) -> Result {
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

/// Claude Code's settings with the hooks added, or `None` with all there.
/// A hook of vilu's already there for an event, by whatever path, counts.
fn claude(text: &str) -> Result<Option<String>> {
    // Hooks from before vilu2 was renamed vilu run `vilu2`: now `vilu`.
    let renamed = text.replace(OLD, COMMAND);
    let mut changed = renamed != text;
    let mut settings: Value = match renamed.trim() {
        "" => json!({}),
        text => serde_json::from_str(text).map_err(|err| format!("settings.json: {err}"))?,
    };
    let Some(settings_map) = settings.as_object_mut() else {
        return Err("settings.json is not an object".into());
    };
    let hooks = settings_map
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or("settings.json: hooks is not an object")?;
    for (event, state) in CLAUDE {
        let groups = hooks
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("settings.json: hooks.{event} is not a list"))?;
        let ours = |group: &Value| {
            let commands = group["hooks"].as_array().into_iter().flatten();
            commands
                .filter_map(|hook| hook["command"].as_str())
                .any(|command| command.contains(COMMAND))
        };
        if !groups.iter().any(ours) {
            let command = format!("{COMMAND} {state}");
            groups.push(json!({ "hooks": [{ "type": "command", "command": command }] }));
            changed = true;
        }
    }
    let text = serde_json::to_string_pretty(&settings)? + "\n";
    Ok(changed.then_some(text))
}

/// Codex's config with `notify` added, or `None` with it there. One there
/// already that runs something else is the user's, and stays.
fn codex(text: &str) -> Result<Option<String>> {
    // Set before vilu2 was renamed vilu.
    let old = r#""vilu2", "set-state""#;
    if text.contains(old) {
        return Ok(Some(text.replace(old, r#""vilu", "set-state""#)));
    }
    // Its Display says where, with the line and a caret, for a terminal.
    let config: toml::Table = toml::from_str(text)
        .map_err(|err| format!("config.toml: {}", err.to_string().trim_end()))?;
    // The program and its arguments, as words.
    let notify = config.get("notify").map(|notify| {
        let words = notify.as_array().into_iter().flatten();
        words
            .filter_map(|word| word.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    });
    match notify {
        None => {}
        Some(notify) if notify.contains("set-state") => return Ok(None),
        Some(notify) => {
            return Err(format!(
                "config.toml has notify running `{notify}` already; codex runs one \
                 program, so have it run `vilu set-state done` too, or put this in \
                 its place: {CODEX}"
            )
            .into());
        }
    }
    // At the top, before any table, where a key of the whole file goes; the
    // rest is left as written, comments and all.
    Ok(Some(format!("{CODEX}\n{text}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hooks_set_by_vilu2_now_run_vilu() {
        let old = r#"{"hooks": {"Stop": [{"hooks": [{"type": "command", "command": "vilu2 set-state done"}]}]}}"#;
        let text = claude(old).unwrap().unwrap();
        assert!(!text.contains("vilu2") && text.contains("\"vilu set-state done\""));
        assert_eq!(text.matches("set-state done").count(), 1);
        let old = "notify = [\"vilu2\", \"set-state\", \"done\"]\n";
        assert_eq!(codex(old).unwrap().unwrap(), format!("{CODEX}\n"));
        assert_eq!(codex(&format!("{CODEX}\n")).unwrap(), None);
    }

    #[test]
    fn claude_gets_the_hooks_it_lacks_and_keeps_its_own() {
        let mine = r#"{"model": "opus", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "say done"}]}]}}"#;
        let text = claude(mine).unwrap().unwrap();
        let settings: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(settings["model"], "opus");
        let stop = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 2);
        assert_eq!(stop[0]["hooks"][0]["command"], "say done");
        assert_eq!(stop[1]["hooks"][0]["command"], "vilu set-state done");
        let waiting = &settings["hooks"]["Notification"][0]["hooks"][0]["command"];
        assert_eq!(waiting, "vilu set-state waiting");
        // Once is enough; by another path, too.
        assert_eq!(claude(&text).unwrap(), None);
        let elsewhere = text.replace("\"vilu set-state", "\"/opt/vilu set-state");
        assert_eq!(claude(&elsewhere).unwrap(), None);
        // From nothing, and not from something that is not settings.
        assert!(claude("").unwrap().is_some());
        assert!(claude("[1]").is_err());
        assert!(claude("{nope").is_err());
    }

    #[test]
    fn codex_gets_notify_at_the_top_unless_it_has_its_own() {
        let mine = "# mine\nmodel = \"o3\"\n\n[profiles.x]\nmodel = \"o4\"\n";
        let text = codex(mine).unwrap().unwrap();
        assert_eq!(text, format!("{CODEX}\n{mine}"));
        let config: toml::Table = toml::from_str(&text).unwrap();
        assert_eq!(config["notify"].as_array().unwrap().len(), 3);
        assert!(config["profiles"]["x"].get("notify").is_none());
        assert_eq!(codex(&text).unwrap(), None);
        let theirs = codex("notify = [\"say\"]\n").unwrap_err().to_string();
        assert!(theirs.contains("running `say` already"));
        assert!(codex("").unwrap().is_some());
        let broken = codex("[x").unwrap_err().to_string();
        assert!(broken.contains("line 1"));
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

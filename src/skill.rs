//! `vilu skill install|uninstall|show`: a skill that teaches agents the
//! `vilu tab` commands, so that an agent in one tab can start, prompt, wait
//! for and read the agents in others. It goes where Claude Code reads
//! skills, and in `~/.agents/skills`, which Codex, OpenCode and the other
//! agents of that convention read.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use crate::{Result, hooks};

/// The skill, as installed.
pub const SKILL: &str = include_str!("skill.md");

/// The folders skills are read from: Claude Code's, then the shared one.
fn roots() -> Result<[PathBuf; 2]> {
    Ok([
        hooks::home("CLAUDE_CONFIG_DIR", ".claude")?.join("skills"),
        Path::new(&std::env::var_os("HOME").ok_or("no HOME")?)
            .join(".agents")
            .join("skills"),
    ])
}

fn file(root: &Path) -> PathBuf {
    root.join("vilu").join("SKILL.md")
}

/// `vilu skill install|uninstall|show`.
pub fn run(args: &[String]) -> Result {
    const SKILLS: crate::args::Usage = crate::args::Usage {
        line: "vilu skill install|uninstall|show",
        flags: &[],
        rest: (1, 1),
        text_after: None,
    };
    match SKILLS.given(args)?.rest[0].as_str() {
        "install" => install(),
        "uninstall" => uninstall(),
        "show" => {
            print!("{SKILL}");
            Ok(())
        }
        other => Err(SKILLS.unknown("skill", other)),
    }
}

/// Write the skill to every root, saying where.
fn install() -> Result {
    for root in roots()? {
        let file = file(&root);
        if fs::read_to_string(&file).is_ok_and(|text| text == SKILL) {
            println!("vilu: the skill is in {} already", file.display());
            continue;
        }
        hooks::write(&file, SKILL)?;
        println!("vilu: skill installed in {}", file.display());
    }
    Ok(())
}

/// Take the skill out of every root, and its folder if nothing else is in it.
fn uninstall() -> Result {
    for root in roots()? {
        let file = file(&root);
        match fs::remove_file(&file) {
            Ok(()) => println!("vilu: skill taken out of {}", file.display()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                println!("vilu: no skill of vilu's in {}", root.display());
            }
            Err(err) => return Err(format!("{}: {err}", file.display()).into()),
        }
        if let Some(folder) = file.parent() {
            // Fails, and keeps the folder, when the user put more in it.
            let _ = fs::remove_dir(folder);
        }
    }
    Ok(())
}

/// Bring the copies installed before up to this binary's, as a new server
/// starts; and add none.
pub fn refresh() {
    let Ok(roots) = roots() else {
        return;
    };
    for root in roots {
        let file = file(&root);
        if fs::read_to_string(&file).is_ok_and(|text| text != SKILL) {
            let _ = hooks::write(&file, SKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_skill_names_every_tab_command() {
        assert!(SKILL.starts_with("---\nname: vilu\ndescription: "));
        for command in [
            "tab new",
            "tab send",
            "tab wait",
            "tab show",
            "tab diff",
            "tab capture",
            "tab switch",
            "tab close",
        ] {
            assert!(SKILL.contains(&format!("vilu {command}")), "{command}");
        }
    }
}

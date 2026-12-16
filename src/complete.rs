//! What Tab completes in the command line, as vim does with 'wildchar':
//! a command's name at the start, and an agent's name after `:tabnew`, or
//! after `:worktree` and a branch. The popup shows what fits.

use std::collections::HashMap;

use crate::agents::Start;

/// vilu's commands, by the name Tab puts in, and what each does.
const COMMANDS: &[(&str, &str)] = &[
    ("agents", "every agent, and those to start"),
    ("changes", "the changes beside the tab"),
    ("detach", "leave; the agents keep running"),
    ("files", "the files beside the tab"),
    ("help", "the keys and commands"),
    ("qall", "close every tab, and stop"),
    ("quit", "close the side, file or tab"),
    ("tabclose", "close the tab"),
    ("tabnew", "a new tab, with an agent"),
    ("tabnext", "the next tab"),
    ("tabprevious", "the tab before"),
    ("worktree", "a new tab on a branch of its own"),
];

/// What vim puts after `:` when lines are picked: from the first of them
/// to the last.
pub const RANGE: &str = "'<,'>";

/// Longest a prompt's text is shown beside its name.
const INFO: usize = 40;

/// A name Tab can put in, and a few words on it.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub word: String,
    pub info: String,
}

/// The names that fit what is typed, the one put in last, and the command
/// before the word they complete.
#[derive(Debug)]
pub struct Completion {
    pub items: Vec<Item>,
    pub at: usize,
    pub before: String,
}

impl Completion {
    /// To the next name, or the one before, round the ends.
    pub fn step(&mut self, forward: bool) {
        let count = self.items.len();
        self.at = (self.at + if forward { 1 } else { count - 1 }) % count;
    }

    /// The command with the name put in.
    pub fn line(&self) -> String {
        format!("{}{}", self.before, self.items[self.at].word)
    }
}

/// What Tab can complete at the end of `line`, typed after `:`, or `None`
/// when nothing fits. Either case fits.
pub fn complete(
    line: &str,
    agents: &[Start],
    prompts: &HashMap<String, String>,
) -> Option<Completion> {
    let typed = line.strip_prefix(':')?;
    // After the lines picked, text for the agent: a prompt's name.
    let ranged = typed.strip_prefix(RANGE);
    let (typed, items) = match ranged.unwrap_or(typed).split_once(' ') {
        None if ranged.is_some() => {
            let mut mine: Vec<Item> = prompts
                .iter()
                .map(|(name, text)| item(name, text.lines().next().unwrap_or_default()))
                .collect();
            mine.sort_by(|a, b| a.word.cmp(&b.word));
            (ranged.unwrap_or_default(), mine)
        }
        Some(_) if ranged.is_some() => return None,
        None => {
            let mut mine: Vec<Item> = prompts
                .iter()
                .map(|(name, text)| item(name, text.lines().next().unwrap_or_default()))
                .collect();
            mine.sort_by(|a, b| a.word.cmp(&b.word));
            let commands = COMMANDS.iter().map(|(name, does)| item(name, does));
            (typed, commands.chain(mine).collect::<Vec<_>>())
        }
        Some((command, rest)) => {
            let words: Vec<&str> = rest.split(' ').collect();
            let typed = match (command, &words[..]) {
                ("tabnew", [typed]) | ("worktree", [_, typed]) => *typed,
                _ => return None,
            };
            let agents = agents.iter().map(|(name, command)| item(name, command));
            (typed, agents.collect())
        }
    };
    let typed_lower = typed.to_lowercase();
    let items: Vec<Item> = items
        .into_iter()
        .filter(|item| item.word.to_lowercase().starts_with(&typed_lower))
        .collect();
    let before = line[..line.len() - typed.len()].to_string();
    (!items.is_empty()).then_some(Completion {
        items,
        at: 0,
        before,
    })
}

fn item(word: &str, info: &str) -> Item {
    let info: String = info.chars().take(INFO).collect();
    Item {
        word: word.to_string(),
        info: info.trim_end().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        let agents = [
            ("Claude".to_string(), "claude".to_string()),
            ("Codex".to_string(), "codex".to_string()),
        ];
        let prompts = HashMap::from([("Review".to_string(), "Review it.\nAll of it.".to_string())]);
        complete(line, &agents, &prompts)
            .map(|completion| completion.items.into_iter().map(|item| item.word).collect())
            .unwrap_or_default()
    }

    #[test]
    fn commands_complete_at_the_start_and_agents_after_tabnew() {
        assert_eq!(
            words(":tab"),
            ["tabclose", "tabnew", "tabnext", "tabprevious"]
        );
        assert_eq!(words(":r"), ["Review"]);
        // After lines picked, only text for the agent.
        assert_eq!(words(":'<,'>"), ["Review"]);
        assert_eq!(words(":'<,'>q"), [""; 0]);
        assert_eq!(words(":").len(), COMMANDS.len() + 1);
        assert_eq!(words(":tabnew "), ["Claude", "Codex"]);
        assert_eq!(words(":tabnew cl"), ["Claude"]);
        assert_eq!(words(":worktree fix co"), ["Codex"]);
        // Nothing fits, or nothing is completed there.
        assert!(words(":zz").is_empty());
        assert!(words(":files c").is_empty());
        assert!(words(":tabnew Claude src").is_empty());
        assert!(words("/tab").is_empty());
    }

    #[test]
    fn a_completion_puts_in_each_name_in_turn() {
        let mut completion = complete(
            ":tabnew c",
            &[
                ("Claude".into(), "claude".into()),
                ("Codex".into(), "codex".into()),
            ],
            &HashMap::new(),
        )
        .unwrap();
        assert_eq!(completion.line(), ":tabnew Claude");
        assert_eq!(completion.items[0].info, "claude");
        completion.step(true);
        assert_eq!(completion.line(), ":tabnew Codex");
        completion.step(true);
        assert_eq!(completion.line(), ":tabnew Claude");
        completion.step(false);
        assert_eq!(completion.line(), ":tabnew Codex");
    }
}

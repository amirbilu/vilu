//! What a command was given, taken apart the same way by every command:
//! options before or after the rest, one it does not know refused, and
//! `--` before what starts with a dash and is not an option.

use crate::Result;

/// An option of a command: its name, its letter if it has one, and what
/// it takes, if it takes something, as said when that is missing.
pub struct Flag {
    long: &'static str,
    short: &'static str,
    takes: &'static str,
}

impl Flag {
    /// One that is there or not, as `--json`, or `-f` and `--force`.
    pub const fn switch(long: &'static str, short: &'static str) -> Flag {
        Flag::taking(long, short, "")
    }

    /// One followed by what it `takes`, whatever that starts with.
    pub const fn taking(long: &'static str, short: &'static str, takes: &'static str) -> Flag {
        Flag { long, short, takes }
    }
}

/// How a command is called.
pub struct Usage {
    /// As `vilu --help` writes it, on one line.
    pub line: &'static str,
    pub flags: &'static [Flag],
    /// The fewest and the most it takes of what is not an option.
    pub rest: (usize, usize),
    /// After this many of those, everything is text, taken as it is typed:
    /// what `vilu tab send` sends may start with a dash.
    pub text_after: Option<usize>,
}

/// What a command was given: its options, by their names, and the rest.
#[derive(Debug, Default)]
pub struct Given {
    options: Vec<(&'static str, String)>,
    pub rest: Vec<String>,
}

impl Given {
    /// Whether the option named `long` was given, by its name or letter.
    pub fn has(&self, long: &str) -> bool {
        self.options.iter().any(|(name, _)| *name == long)
    }

    /// What the option named `long` was given, the last time it was.
    pub fn value(&self, long: &str) -> Option<&str> {
        let mut given = self.options.iter().rev();
        given
            .find(|(name, _)| *name == long)
            .map(|(_, value)| value.as_str())
    }
}

impl Usage {
    /// `args` taken apart, or what is wrong with them and how the command
    /// is called. `-` alone is not an option: it stands for stdin.
    pub fn given(&self, args: &[String]) -> Result<Given> {
        let wrong = |what: String| format!("{what}; usage: {}", self.line);
        let mut given = Given::default();
        let mut options = true;
        let mut words = args.iter();
        while let Some(word) = words.next() {
            let text = self.text_after.is_some_and(|n| given.rest.len() >= n);
            if !options || text || word == "-" || !word.starts_with('-') {
                given.rest.push(word.clone());
                continue;
            }
            if word == "--" {
                options = false;
                continue;
            }
            let known = |flag: &&Flag| word == flag.long || word == flag.short;
            let flag = self
                .flags
                .iter()
                .find(known)
                .ok_or_else(|| wrong(format!("unknown option {word}")))?;
            let value = match flag.takes {
                "" => String::new(),
                takes => words
                    .next()
                    .ok_or_else(|| wrong(format!("{word} takes {takes}")))?
                    .clone(),
            };
            given.options.push((flag.long, value));
        }
        let (fewest, most) = self.rest;
        if given.rest.len() < fewest {
            return Err(wrong("missing argument".into()).into());
        }
        if let Some(extra) = given.rest.get(most) {
            return Err(wrong(format!("unexpected argument {extra}")).into());
        }
        Ok(given)
    }

    /// The error of a word that is not one of a command's own commands,
    /// as `vilu` says it of one that is not its own.
    pub fn unknown(&self, command: &str, word: &str) -> Box<dyn std::error::Error> {
        format!("unknown command: {command} {word}; usage: {}", self.line).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOW: Usage = Usage {
        line: "vilu tab show <tab> [--json]",
        flags: &[
            Flag::switch("--json", ""),
            Flag::switch("--all", "-a"),
            Flag::taking("--timeout", "", "a time, as 9m"),
        ],
        rest: (1, 2),
        text_after: None,
    };

    fn given(usage: &Usage, args: &[&str]) -> std::result::Result<Given, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        usage.given(&args).map_err(|err| err.to_string())
    }

    #[test]
    fn options_are_taken_before_or_after_the_rest_by_name_or_letter() {
        for args in [&["--json", "%1", "-a"][..], &["%1", "--all", "--json"]] {
            let given = given(&SHOW, args).unwrap();
            assert_eq!(given.rest, ["%1"]);
            assert!(given.has("--json") && given.has("--all") && !given.has("--timeout"));
        }
        // What one takes is the next word, whatever it starts with; given
        // twice, the last.
        let timed = given(&SHOW, &["--timeout", "-5", "1", "--timeout", "9m"]).unwrap();
        assert_eq!(
            (timed.value("--timeout"), &timed.rest[..]),
            (Some("9m"), &["1".to_string()][..])
        );
    }

    #[test]
    fn what_is_wrong_is_said_with_how_the_command_is_called() {
        let usage = "; usage: vilu tab show <tab> [--json]";
        let wrong = |args: &[&str]| given(&SHOW, args).unwrap_err();
        assert_eq!(
            wrong(&["1", "--jsno"]),
            format!("unknown option --jsno{usage}")
        );
        assert_eq!(wrong(&["-x", "1"]), format!("unknown option -x{usage}"));
        // No letters together, and no value after `=`.
        assert_eq!(
            wrong(&["1", "--timeout=9m"]),
            format!("unknown option --timeout=9m{usage}")
        );
        assert_eq!(wrong(&["--json"]), format!("missing argument{usage}"));
        assert_eq!(
            wrong(&["1", "2", "3"]),
            format!("unexpected argument 3{usage}")
        );
        assert_eq!(
            wrong(&["1", "--timeout"]),
            format!("--timeout takes a time, as 9m{usage}")
        );
    }

    #[test]
    fn two_dashes_end_the_options_and_one_alone_is_not_one() {
        let dashed = given(&SHOW, &["--json", "--", "-x", "--all"]).unwrap();
        assert_eq!(dashed.rest, ["-x", "--all"]);
        assert!(dashed.has("--json") && !dashed.has("--all"));
        assert_eq!(given(&SHOW, &["-"]).unwrap().rest, ["-"]);
        assert_eq!(given(&SHOW, &[""]).unwrap().rest, [""]);
    }

    #[test]
    fn text_is_taken_as_it_is_typed() {
        let send = Usage {
            line: "vilu tab send <tab> [text]",
            flags: &[],
            rest: (1, usize::MAX),
            text_after: Some(1),
        };
        let sent = given(&send, &["%1", "--force", "-x", "--", "-"]).unwrap();
        assert_eq!(sent.rest, ["%1", "--force", "-x", "--", "-"]);
        // Before the tab, an option is still one, and there is none.
        let wrong = given(&send, &["--force", "%1"]).unwrap_err();
        assert!(
            wrong.starts_with("unknown option --force; usage: "),
            "{wrong}"
        );
        assert_eq!(
            given(&send, &["--", "-1", "-x"]).unwrap().rest,
            ["-1", "-x"]
        );
    }
}

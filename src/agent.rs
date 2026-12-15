//! The agents vilu2 knows: what starts each one, and what resumes a
//! conversation with it.

use std::env;

/// The program a new session runs, and its arguments: Claude Code, unless
/// `VILU2_AGENT` names another command line, run by the shell.
pub fn command() -> (String, Vec<String>) {
    match env::var("VILU2_AGENT") {
        Ok(line) if !line.trim().is_empty() => ("sh".into(), vec!["-c".into(), line]),
        _ => ("claude".into(), Vec::new()),
    }
}

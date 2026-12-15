//! What a new tab runs.

use std::env;

/// The program a new tab runs, and its arguments: your shell, as in tmux.
/// `$SHELL`, or `/bin/sh` without one.
pub fn command() -> (String, Vec<String>) {
    let shell = env::var("SHELL")
        .ok()
        .filter(|shell| !shell.trim().is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    (shell, Vec::new())
}

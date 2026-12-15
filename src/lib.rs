//! vilu2: a vim-inspired agent multiplexer.

mod agent;
mod agents;
mod app;
mod changes;
mod complete;
mod config;
mod diff;
mod file;
mod git;
mod highlight;
mod hooks;
pub mod server;
mod session;
mod state;
mod theme;
mod tree;
mod ui;
mod vim;
mod watch;

/// What every role returns: done, or why not.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// `vilu2 install-hooks claude|codex`.
pub fn install_hooks(agent: Option<&str>) -> Result {
    hooks::install(agent)
}

/// The argument the client starts the server with. Not for typing.
pub const SERVE: &str = "__serve";

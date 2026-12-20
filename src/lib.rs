//! vilu: a vim-inspired agent multiplexer.

mod agent;
mod agents;
mod app;
#[cfg(test)]
mod chance;
mod changes;
mod complete;
mod config;
pub mod crash;
mod diff;
mod file;
mod git;
mod highlight;
mod hooks;
pub mod server;
mod session;
pub mod skill;
mod state;
mod theme;
mod tree;
mod ui;
mod vim;
mod watch;

/// What every role returns: done, or why not.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// `vilu hooks install|uninstall <agent>`.
pub fn hooks(args: &[String]) -> Result {
    let agent = args.get(1).map(String::as_str);
    match args.first().map(String::as_str) {
        Some("install") => hooks::install(agent),
        Some("uninstall") => hooks::uninstall(agent),
        _ => Err("hooks install <agent>, or hooks uninstall <agent>".into()),
    }
}

/// The argument the client starts the server with. Not for typing.
pub const SERVE: &str = "__serve";

//! vilu: a vim-inspired agent multiplexer.

mod agent;
mod agents;
mod app;
mod args;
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
    const HOOKS: args::Usage = args::Usage {
        line: "vilu hooks install|uninstall claude|codex|opencode",
        flags: &[],
        rest: (2, 2),
        text_after: None,
    };
    let given = HOOKS.given(args)?;
    let agent = given.rest[1].as_str();
    if !["claude", "codex", "opencode"].contains(&agent) {
        return Err(HOOKS.unknown("hooks", &given.rest.join(" ")));
    }
    match given.rest[0].as_str() {
        "install" => hooks::install(Some(agent)),
        "uninstall" => hooks::uninstall(Some(agent)),
        other => Err(HOOKS.unknown("hooks", other)),
    }
}

/// The argument the client starts the server with. Not for typing.
pub const SERVE: &str = "__serve";

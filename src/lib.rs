//! vilu2: a vim-inspired multiplexer for coding agents.

mod agent;
mod app;
mod command;
mod config;
mod diff;
mod git;
pub mod server;
mod session;
mod state;
mod tree;
mod ui;
mod vim;
mod watch;

/// What every role returns: done, or why not.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// The argument the client starts the server with. Not for typing.
pub const SERVE: &str = "__serve";

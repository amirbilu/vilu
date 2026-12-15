//! vilu2: a vim-inspired multiplexer for coding agents.
//!
//! One binary, run as a window onto the server or as the server itself.
//!
//!   vilu2               attach, starting the server if it isn't running
//!   vilu2 ls            whether the server runs, and its windows
//!   vilu2 kill          stop the server and every agent in it
//!   vilu2 report ...    from an agent's hook: what it is doing

use std::{env, process::ExitCode};

use vilu2::{SERVE, server};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        None => server::client::attach(),
        Some(SERVE) => server::serve::run(),
        Some("ls") => server::client::list(),
        Some("kill") => server::client::kill(),
        Some("report") => server::client::report(&args[1..]),
        Some("-V" | "--version") => {
            println!("vilu2 {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => Err(format!("unknown command: {other}").into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("vilu2: {err}");
            ExitCode::FAILURE
        }
    }
}

//! vilu: a vim-inspired agent multiplexer.
//!
//! One binary, run as a window onto the server or as the server itself.
//!
//!   vilu               attach, starting the server if it isn't running
//!   vilu ls            whether the server runs, and its windows
//!   vilu kill          stop the server and every tab in it
//!   vilu set-state S   from an agent's hooks: working, waiting or done
//!   vilu install-hooks A   set claude's or codex's hooks to set-state

use std::{env, process::ExitCode};

use vilu::{SERVE, server};

const USAGE: &str = "\
vilu: a vim-inspired agent multiplexer

  vilu                         attach, starting the server if needed
  vilu ls                      the tabs, and what each agent is doing
  vilu tab send <tab> <text>   type text to a tab's agent, and Enter
  vilu tab wait <tab>          until its agent is done; 2 if it waits for you
  vilu kill                    stop the server and every agent
  vilu install-hooks claude    let tabs know when Claude Code waits or is done
  vilu install-hooks codex     the same for Codex
  vilu --version

Inside, :help lists the keys and commands.
";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        // As tmux does, not inside one of its own tabs: that would show
        // the server inside itself.
        None if env::var_os("VILU_TAB").is_some() => {
            Err("already in a vilu tab; :detach leaves it".into())
        }
        None => server::client::attach(),
        Some(SERVE) => server::serve::run(),
        Some("ls") => server::client::list(),
        Some("kill") => server::client::kill(),
        Some("install-hooks") => vilu::install_hooks(args.get(1).map(String::as_str)),
        Some("set-state") => server::client::set_state(&args[1..]),
        Some("hook") => server::client::hook(&args[1..]),
        Some("tab") => server::client::tab(&args[1..]),
        Some("-h" | "--help" | "help") => {
            print!("{USAGE}");
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("vilu {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(other) => Err(format!("unknown command: {other}; vilu --help lists them").into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("vilu: {err}");
            ExitCode::FAILURE
        }
    }
}

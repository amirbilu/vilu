//! vilu: a vim-inspired agent multiplexer.
//!
//! One binary, run as a window onto the server or as the server itself.
//!
//! What people type is in USAGE. What agents' hooks run is not:
//!
//!   vilu hook A S      from agent A's hooks: its state S, and its session
//!   vilu set-state S   as hooks installed before 0.7.1 run it

use std::{env, process::ExitCode};

use vilu::{SERVE, server};

const USAGE: &str = "\
vilu: a vim-inspired agent multiplexer

  vilu                           attach, starting the server if needed
  vilu ls                        the tabs, and what each agent is doing
  vilu kill                      stop the server and every agent
  vilu restart [--now]           a new server, as after an upgrade, once no
                                 agent is working; the agents resume

  vilu tab new [Agent] [dir]     open a tab, here or in dir, starting Agent
  vilu tab send <tab> <text>     type text to a tab's agent, and Enter
  vilu tab wait <tab>            until its agent is done; 2 if it needs you
  vilu tab capture <tab> [-a]    the text on its screen; -a with what
                                 scrolled off the top
  vilu tab close <tab>           close it, if nothing runs there; -f anyway
  vilu tab list                  as vilu ls

  vilu hooks install codex       tabs know what Codex does, and it resumes
                                 after a reboot; Claude Code needs none
  vilu hooks uninstall <agent>

  vilu skill install             teach the agents vilu's tab commands, so
                                 one can start and wait for the others
  vilu skill uninstall
  vilu skill show                the skill, as installed

  vilu --version

A tab is its number or its folder's name, as vilu ls shows.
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
        Some(SERVE) => server::serve::run(&args[1..]),
        Some("ls") => server::client::list(),
        Some("kill") => server::client::kill(),
        Some("restart") => server::client::restart(&args[1..]),
        Some("hooks") => vilu::hooks(&args[1..]),
        // As 0.7.0 had it.
        Some("install-hooks") => vilu::hooks(&[&["install".to_string()], &args[1..]].concat()),
        Some("set-state") => server::client::set_state(&args[1..]),
        Some("hook") => server::client::hook(&args[1..]),
        Some("tab") => server::client::tab(&args[1..]),
        Some("skill") => vilu::skill::run(&args[1..]),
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

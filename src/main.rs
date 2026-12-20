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
  vilu ls [--json]               the tabs, and what each agent is doing
  vilu kill                      stop the server and every agent
  vilu restart [--now]           a new server, as after an upgrade, once no
                                 agent is working; the agents resume

  vilu tab new [Agent] [dir]     open a tab, here or in dir, starting Agent;
      [-w branch] [-p prompt]    in a new git worktree of branch; with a first
                                 prompt, given once the agent can take it;
                                 prints the tab's id, as %7
  vilu tab send <tab> [text]     type text to a tab's agent, and Enter; 2 if
                                 it needs you, and nothing is typed
  vilu tab wait <tab>...         until none of their agents is working, or
      [--any] [--timeout 9m]     with --any until one is not: 0 done, 2 one
                                 needs you, 3 one closed or its agent left,
                                 4 the timeout passed
  vilu tab show <tab> [--json]   its agent, state, folder, branch and changes
  vilu tab diff <tab> [rev]      what changed there since its branch left
      [--stat]                   main, or since rev, as :changes counts it
  vilu tab capture <tab> [-a]    the text on its screen; -a with what
                                 scrolled off the top
  vilu tab switch <tab>          show it in every attached window, as gt goes
                                 to it, with the keys vilu's: i types to it
  vilu tab close <tab> [-f]      close it, if nothing runs there; -f anyway
  vilu tab list [--json]         as vilu ls

  vilu hooks install <agent>     claude or codex: tabs know what it does,
                                 and it resumes after a reboot
  vilu hooks uninstall <agent>

  vilu skill install             teach the agents vilu's tab commands, so
                                 one can start and wait for the others
  vilu skill uninstall
  vilu skill show                the skill, as installed

  vilu --version

A tab is its number or its folder's name, as vilu ls shows, or its id as
%7, which it keeps while its number goes down as tabs before it close.

Options go before or after the rest; -a, -f, -p and -w are also --all,
--force, --prompt and --worktree. One a command does not know is an error,
as is a word too many; -- ends the options, for a name that starts with a
dash. What follows tab send's <tab> is its text, whatever it starts with.
With no text, or - for it or for -p's prompt, that is read from stdin.

A command ends with 0, or with 1 and says why on stderr; tab send and tab
wait also end as said above.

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
        Some("ls") => server::client::list(&args[1..]),
        Some("kill") => server::client::kill(&args[1..]),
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

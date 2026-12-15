# vilu2

A vim-inspired multiplexer for coding agents: sessions in tabs, each with its
files and changes beside it, kept running in a background server when the
window closes.

So far: agents in tabs, kept running by the server. Each terminal attached
to it looks at its own tab.

```
vilu2                 attach, starting the server and an agent if needed
vilu2 ls              what the server holds
vilu2 kill            stop the server, and every agent with it
VILU2_AGENT='codex'   run another agent, as a shell command line

AGENT mode            keys go to the agent
  Ctrl-w N            to NORMAL mode
  Ctrl-w d            leave; the agents keep running
  Ctrl-w Ctrl-w       a Ctrl-w for the agent
NORMAL mode
  i                   back to the agent
  gt  gT              next and previous tab
  :tabnew [folder]    a new agent, in that folder
  :q                  close the tab, and its agent
```

The socket is `/tmp/vilu2-<uid>/socket`, in a folder only you can open.

This is the layout the code will grow into.

```
src/
  main.rs            which role this process plays: window, server or report
  app.rs             what is open, and which window has the keys; events in,
                     frames out
  command.rs         the `:` commands
  config.rs          the config file, and the built-in key table
  state.rs           the tabs saved between runs
  agent.rs           the agents it knows: how to start and resume each
  git.rs             what git says about a repository
  tree.rs            a directory's files, as rows
  diff.rs            a file's changes, as two sides
  watch.rs           notice of files changing
  vim/               the editing model every window shares
    buffer.rs          lines with a cursor, and the motions over them
    window.rs          a buffer shown in an area of the screen
    keys.rs            key names, and the keys a config maps to actions
  ui/                drawing the screen, and nothing else
    tabs.rs            the row of sessions, and the mode
    windows.rs         the main and side windows
    command_row.rs     the bottom row: `:` commands, `/` searches, messages
  session/           one tab
    terminal.rs        the pseudo-terminal an agent runs in, and its screen
    status.rs          working, waiting or idle, as the agent reports it
  server/            the app as a background process, and its clients
    serve.rs           runs the app, draws a frame for each attached client
    client.rs          a client: keys and size in, frames out
```

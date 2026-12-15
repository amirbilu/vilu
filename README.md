# vilu2

A vim-inspired multiplexer for coding agents: sessions in tabs, each with its
files and changes beside it, kept running in a background server when the
window closes.

So far: agents in tabs, kept running by the server, with the files or the
git changes in a column on the right; a file or a side-by-side diff opens in
place of the agent. Each terminal attached to it looks at its own tab.
A tab whose program rings the bell, or sends a notification (OSC 9, 777
or 99), while you look elsewhere turns amber until you look at it, and
the bell goes on to your own terminal too. Claude Code does either when it
stops for you: `/config` → Notifications.
The bottom row is a statusline drawn like the tab row: AGENT at its left
end means keys go to the program in the tab.

```
vilu2                 attach, starting the server and a tab if needed;
                      a tab runs your $SHELL, where you start an agent
vilu2 ls              what the server holds
vilu2 kill            stop the server, and every agent with it

AGENT mode            keys go to the agent
  Ctrl-w N            to NORMAL mode
  Ctrl-w l  Ctrl-w h  to the side column, opening it, and back
  Ctrl-w d            leave; the agents keep running
  Ctrl-w Ctrl-w       a Ctrl-w for the agent
NORMAL mode
  i                   back to the agent
                      on the agent, NORMAL mode reads its terminal: what
                      scrolled off, then its screen; j k gg G Ctrl-d/u
                      move over it, and V y p pick its lines too
  gt  gT              next and previous tab
  j k G gg  Ctrl-d/u  move, as in vim
  Enter               in the side column: open a folder, file or diff
  -                   the folder above
  ]c  [c              next and previous change, on to the next file
  /text  n  N        search the window, and on or back; capitals must match
  V  y               pick lines, and keep them
  p                   put them in the tab's program as path:12-14, to
                      say what to do with them
  Ctrl-o              back to the agent from a file or diff
  Ctrl-w c            in the side column: close it
  :files  :changes    what the side column shows, opening it
  :tabnew [folder]    a new tab, in that folder
  :worktree {branch}  a new tab in a git worktree of the branch, beside
                      the repository; the branch is made if it is new
  :q                  close the file or diff, else leave as Ctrl-w d does
  :tabclose           close the tab, and stop its agent
  Ctrl-l              draw the screen again
```

The socket is `/tmp/vilu2-<uid>/socket`, in a folder only you can open.
The tabs are saved in `~/.local/state/vilu2/tabs` (or under
`$XDG_STATE_HOME`), each in the folder its shell has got to, and a new
server opens them again: after a reboot, `vilu2` brings back your tabs with
a shell in each. What ran in them is yours to start again, such as
`claude --continue`.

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
    tabs.rs            the row of sessions
    windows.rs         the main and side windows
    command_row.rs     the statusline, or a `:` command being typed
  session/           one tab
    terminal.rs        the pseudo-terminal an agent runs in, and its screen
    status.rs          working, waiting or idle, as the agent reports it
  server/            the app as a background process, and its clients
    serve.rs           runs the app, draws a frame for each attached client
    client.rs          a client: keys and size in, frames out
```

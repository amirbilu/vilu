# vilu2

A vim-inspired multiplexer for coding agents: sessions in tabs, each with its
files and changes beside it, kept running in a background server when the
window closes.

So far: agents in tabs, kept running by the server, with the files or the
git changes in a column on the right; a file or a side-by-side diff opens in
place of the agent. Each terminal attached to it looks at its own tab.
A tab follows its shell: after `cd`, its name, files and changes are the
new folder's.
A tab whose program rings the bell, or sends a notification (OSC 9, 777
or 99), while you look elsewhere turns amber until you look at it, and
the bell goes on to your own terminal too. Claude Code does either when it
stops for you: `/config` → Notifications.
The bottom row is a statusline drawn like the tab row: TERMINAL at its left
end means keys go to the program in the tab; elsewhere the cursor is a
block, as in vim.

On Linux or macOS, the latest release, into `~/.local/bin`:

```
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu2/master/install.sh | sh
```

`VILU2_VERSION=v0.1.0` picks another release, and `VILU2_INSTALL_DIR`
another folder. Or build it with Rust: `cargo install --locked --path .`

A release is a tag that matches the version in `Cargo.toml`:
`git tag v0.1.0 && git push origin v0.1.0` builds it for Linux and macOS,
x86-64 and ARM, and publishes it once every build is on it.

```
vilu2                 attach, starting the server and a tab if needed;
                      a tab runs your $SHELL, where you start an agent
vilu2 ls              what the server holds, and what each agent does
vilu2 kill            stop the server, and every agent with it
vilu2 set-state S     from an agent's hooks: working, waiting or done
vilu2 install-hooks A set claude's or codex's hooks to call set-state

TERMINAL mode         keys go to the program in the tab
  Ctrl-w N            to NORMAL mode
  Ctrl-w l  Ctrl-w h  to the side column, opening it, and back (or arrows)
  Ctrl-w d            leave; the agents keep running
  Ctrl-w Ctrl-w       a Ctrl-w for the agent
NORMAL mode
  i                   back to TERMINAL mode
                      on the agent, NORMAL mode reads its terminal: what
                      scrolled off, then its screen; j k gg G Ctrl-d/u
                      move over it, and V y p pick its lines too
                      a program with the whole screen (less, vim) is
                      paged with Ctrl-d/u, and j k past its edge turn
                      its mouse wheel, if it listens for one
  gt  gT              next and previous tab, to type to it; 3gt: tab 3
  j k G gg  Ctrl-d/u  move, as in vim; a number counts: 5j, 42G
  :42                 to line 42; in a diff, the file's line 42
  Enter               in the side column: open a folder, file or diff
                      a diff opens again where you left it
  -                   the folder above
  ]c  [c              next and previous change, on to the next file
  /text  n  N         search the window, and on or back; capitals must match
  V  y                pick lines, and keep them
  p                   put them in the tab's program as path:12-14, to
                      say what to do with them
  Ctrl-o              back to TERMINAL mode from a file or diff
  Ctrl-w c            in the side column: close it
  :files  :changes    what the side column shows, opening it
  :changes HEAD~1     compare with that commit; :changes to go back
  :tabnew [folder]    a new tab, in that folder
  :worktree {branch}  a new tab in a git worktree of the branch, beside
                      the repository; the branch is made if it is new
                      both start from the folder under the cursor in
                      the files, if you are there
  :q  :q!  :wq  :x    close the file or diff, else leave as Ctrl-w d does
  :tabclose           close the tab, and stop its agent
  Ctrl-l              draw the screen again
```

The socket is `/tmp/vilu2-<uid>/socket`, in a folder only you can open.
The tabs are saved in `~/.local/state/vilu2/tabs` (or under
`$XDG_STATE_HOME`), each in the folder its shell has got to, and a new
server opens them again: after a reboot, `vilu2` brings back your tabs with
a shell in each. What ran in them is yours to start again, such as
`claude --continue`.

A tab shows what its agent is doing: a turning mark while it works; amber
while it waits for you, until it goes on; amber when it is done while you
looked elsewhere, until you look. It knows from the progress bar terminals
read (OSC 9;4, as Windows Terminal and Ghostty do: busy, done, paused),
with nothing to set up for an agent that prints one. A progress bar cannot
say that the agent waits for you; its hooks can, with `vilu2 set-state`.
Each tab has `VILU2_TAB` and `VILU2_SOCKET` set, so a hook run by an agent
in it knows where to report; outside a vilu2 tab, `vilu2 set-state` does
nothing, so the hooks do no harm anywhere else. A progress bar ending does
not end waiting: only the agent says it went on.

`vilu2 install-hooks claude` adds these to `~/.claude/settings.json` (or
under `$CLAUDE_CONFIG_DIR`), keeping what is there; run again, it does
nothing:

```json
{
  "hooks": {
    "UserPromptSubmit": [{ "hooks": [{ "type": "command", "command": "vilu2 set-state working" }] }],
    "PostToolUse": [{ "hooks": [{ "type": "command", "command": "vilu2 set-state working" }] }],
    "Notification": [{ "hooks": [{ "type": "command", "command": "vilu2 set-state waiting" }] }],
    "Stop": [{ "hooks": [{ "type": "command", "command": "vilu2 set-state done" }] }]
  }
}
```

Waiting is a question or a permission to give; after you answer, the next
tool's PostToolUse says it is working again. `vilu2 install-hooks codex`
puts `notify = ["vilu2", "set-state", "done"]` at the top of
`~/.codex/config.toml` (or under `$CODEX_HOME`), which says when each turn
ends; a `notify` of your own there is left as it is, and said.

Keys can be changed in `~/.config/vilu2/config.toml` (or under
`$XDG_CONFIG_HOME`). Every key vilu2 has is listed in
[`src/keys.toml`](src/keys.toml); your file changes them one by one, in the
same format, and is read again whenever you save it:

```toml
# The key in Ctrl-w's place in TERMINAL mode, as vim's 'termwinkey'.
termwinkey = "<C-a>"

[normal]                      # Normal mode
"o" = "open"                  # another key for an action
"<Space>r" = ":review"        # keys in a row, running a command
"<C-o>" = ""                  # take a key away

[terminal]                    # TERMINAL mode; other keys are the program's
"<C-n>" = "leave_typing"

[prompts]                     # text the command types to the program, then Enter
review = "Review the uncommitted changes and list anything risky."
```

Keys are written as in vim: `<C-x>`, `<CR>`, `<Esc>`, `<Space>`, `<Tab>`.
Give keys under `[terminal]` a Ctrl key, as they are taken from what you
type. A mistake in the file is shown on the bottom row, and the keys stay
as they were.

The code:

```
src/
  main.rs            which role this process plays: client or server
  app.rs             the tabs and what each client sees; keys in, actions out
  config.rs          the keys, from keys.toml and your config file
  hooks.rs           install-hooks: agents' hooks set to say their state
  agent.rs           what a new tab runs: your shell
  state.rs           the tabs saved between runs
  git.rs             what git says about a repository
  tree.rs            a folder's files, as rows
  changes.rs         the files git says changed, as rows
  diff.rs            a file's changes, as two sides
  file.rs            a file's text, with its syntax colors from highlight.rs
  watch.rs           notice of files changing
  theme.rs           the colors
  vim/               the editing model every window shares
    buffer.rs          what a window shows, as rows
    window.rs          a buffer in an area of the screen, with a cursor
  ui/                drawing the screen, and nothing else
    tabs.rs            the row of tabs
    command_row.rs     the statusline, or a `:` command being typed
  session/           one tab
    terminal.rs        the pseudo-terminal its program runs in, and its screen
  server/            the app as a background process, and its clients
    serve.rs           runs the app, draws a frame for each attached client
    client.rs          a client: keys and size in, frames out
```

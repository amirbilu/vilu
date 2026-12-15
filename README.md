<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>A vim-inspired agent multiplexer.</b></p>

Coding agents in tabs, each with its files and live diffs beside it, any line
you pick ready to put in its prompt, and every tab telling you when its agent
needs you. All in your terminal, with vim's modes and keys, kept running in a
server when you close the window, as tmux keeps your shells.

![Two Claude Code sessions in vilu: starting them from the agents list, seeing both finish, reading one's diff, picking lines in it and sending them back to the agent](assets/demo.gif)

**Run** agents side by side. **See** which one needs you. **Read** what it
changed. **Point** at a line, and ask.

## Why vilu

- **Any agent, in its own interface.** Each tab is a real terminal running
  your shell: start Claude Code, Codex, or anything else in it, as you would
  anywhere, or let `:tabnew Claude` type it for you. When the agent quits,
  you're at your prompt. Nothing in vilu is tied to one agent.
- **No agent waits unnoticed.** A tab shows a turning mark while its agent
  works, and turns amber when it waits for you or finishes while you look
  elsewhere. The bell goes on to your own terminal too.
- **Kept running.** Close the window, or leave with `:detach`: the agents
  go on in the server. Attach from another terminal and they are there. After
  a reboot your tabs come back, each in its folder.
- **Live, side-by-side diffs.** Every change since your branch left `main`,
  syntax highlighted, updating while the agent is still typing.
- **Point, then ask.** `V` to pick lines, `y` to yank, `p` to put
  `src/app.rs:3-5` in the agent's prompt.
- **vim keys throughout.** Scrollback, files, changes, diffs: all buffers, all
  moved through with the motions your hands already know.
- **Small on purpose.** One Rust binary. No plugins, no config needed.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Needs `git`. Builds for Linux (x86-64, ARM) and macOS (Apple silicon, Intel);
or with Rust, `cargo install --locked --path .` in a clone.

Then, to have Claude Code or Codex say what they are doing (see
[Agents](#agents)):

```sh
vilu install-hooks claude
vilu install-hooks codex
```

<details>
<summary>Options and uninstalling</summary>

- `VILU_INSTALL_DIR` installs somewhere other than `~/.local/bin`.
- `VILU_VERSION=v0.6.0` installs another release.
- `VILU_ICONS=0` does without [Nerd Font](https://www.nerdfonts.com) icons.
- The open tabs are saved in `~/.local/state/vilu/tabs`. Delete that folder,
  the binary, and the hooks `install-hooks` added to uninstall.

</details>

<details>
<summary>Coming from vilu 0.6</summary>

0.7 is a new vilu: an agent multiplexer, with a server that keeps the tabs
running. Tabs run your shell, so start an agent in one with `:tabnew Claude`,
and leave with `:detach`. The config file has a new format (see
[Config](#config)): 0.6's `[nmap]` and `[amap]` are shown as a mistake on the
command line until they are written again as `[normal]` and `[terminal]`.

</details>

<details>
<summary>On macOS</summary>

- Colors need a terminal with 24-bit color: iTerm2, Ghostty, kitty, WezTerm,
  or Terminal.app from macOS 26.
- Turn on "Use Option as Meta key" for an agent's Option keys to arrive.
- A release downloaded with a browser is held back by Gatekeeper; the
  installer above is not. To let it run: `xattr -d com.apple.quarantine vilu`.
- A tab follows its shell to another folder only when the shell says where
  it is, with OSC 7, which most shells can be set up to print. Linux needs
  nothing: vilu asks the system.

</details>

## Use

```sh
vilu          # attach, starting the server if needed
vilu ls       # what the server holds, and what each agent is doing
vilu kill     # stop the server, and every agent with it
```

A new server opens on a start screen, as vim does: `:tabnew Claude` starts
an agent, `:tabnew` a shell. The tabs open when it last stopped come back
instead.

The mode sits at the left of the statusline: **TERMINAL** while keys go to
the program in the tab, **NORMAL** to read, **VISUAL LINE** to pick. Outside
TERMINAL mode the cursor is a block, as in vim.

| Key                     | Does                                              |
| ----------------------- | ------------------------------------------------- |
| `Ctrl-w N`              | stop typing, start reading                        |
| `Ctrl-w h` `l`          | to the window on the left, right (or the arrows)  |
| `Ctrl-w w` `Ctrl-w Ctrl-w` | to the other window                            |
| `Ctrl-w c`              | in the side column: close it                      |
| `Ctrl-w .`              | a `Ctrl-w` for the program                        |
| `i` `a`                 | back to typing                                    |
| `h j k l` `w b e` `0 $` | move; in a diff, `h l 0 $` slide long lines       |
| `gg` `G` `42G` `5j`     | jump; counts work                                 |
| `Ctrl-d` `Ctrl-u`       | half a page; a full-screen program, a page of it  |
| `k` `j` at the edge     | a full-screen program's mouse wheel, if it has one|
| `/` `n` `N`             | search the window; next, previous match           |
| `]c` `[c`               | next, previous change, on to the next file        |
| `gt` `gT` `3gt`         | next, previous, third tab                         |
| `]w` `[w`               | next, previous tab whose agent needs you          |
| `:agents`               | every agent: doing what, since when, saying what  |
| `Enter` `-`             | open what's under the cursor; up a folder         |
| `V` `y` `p`             | pick lines, yank them, put them in the prompt     |
| `Ctrl-o`                | back from a file or diff to the tab's program     |
| `:tabnew [Agent] [dir]` | new tab, here or in `dir`, starting `Agent`       |
| `:worktree branch [Agent]` | new tab in a git worktree on `branch`          |
| `:files` `:changes`     | switch the side column                            |
| `:changes HEAD~1`       | compare with that commit; `:changes` to go back   |
| `:42`                   | go to line 42; in a diff, the file's line 42      |
| `:q` `:wq` `:x`         | close the side column, file or diff, or the tab   |
| `:q!` `:tabclose!`      | close the tab, and stop what runs in it           |
| `:detach`               | leave; the agents keep running                    |
| `Ctrl-l`                | draw the screen again                             |

In NORMAL mode the tab's terminal is a buffer like any other: what scrolled
off, then its screen. `:tabnew` and `:worktree` start from the folder under
the cursor when you are in the files. A diff opens again where you left it.

`:q` closes what the cursor is in, as in vim. On a tab it closes the tab only
when its shell is at its prompt; with an agent still running there it says
so, and `:q!` stops it. Closing the last tab stops the server.

`Tab` in the command line completes, as in vim: a command's name, yours
included, and an agent's after `:tabnew` or `:worktree branch`. What fits
opens in a popup above it; `Tab` again for the next, `Shift-Tab` for the one
before.

`Esc` belongs to the program: it's how you stop an agent mid-task.

## Agents

A tab knows what its agent is doing in two ways:

- **The progress bar terminals read** (OSC 9;4, as Windows Terminal and
  Ghostty show it): busy, done, or paused, with nothing to set up. Claude
  Code prints it only in terminals it knows to show it.
- **The agent's hooks**, which run `vilu set-state working`, `waiting` or
  `done`. Only hooks can say that an agent waits for you.

`vilu install-hooks claude` adds these to `~/.claude/settings.json` (or
under `$CLAUDE_CONFIG_DIR`), keeping what is there; run again, it does
nothing:

| Claude Code hook   | Says    |
| ------------------ | ------- |
| `UserPromptSubmit` | working |
| `PostToolUse`      | working |
| `Notification`     | waiting |
| `Stop`             | done    |

`vilu install-hooks codex` puts `notify = ["vilu", "set-state", "done"]`
at the top of `~/.codex/config.toml` (or under `$CODEX_HOME`), which says
when each turn ends. A `notify` of your own there is left as it is, and said.

Each tab has `VILU_TAB` and `VILU_SOCKET` set, so a hook run by an agent in
it knows where to report. Outside a vilu tab, `vilu set-state` does nothing,
so the hooks do no harm anywhere else. A key you type to a waiting agent is
your answer, and ends its waiting.

What a hook hands over is kept with the state: the `message` in the JSON
Claude Code's hooks give on stdin, such as "Claude needs your permission to
use Bash", or Codex's last message. Words after the state are taken too:
`vilu set-state done "Tests pass"`. `:agents` lists every tab, what its
agent is doing, for how long, and what it said; `Enter` goes to it, and `]w`
goes to the next one that needs you, `[w` to the one before. `vilu ls` says the same.

Below the tabs, `:agents` lists the agents installed, found on your PATH:
Claude Code (`Claude`), Codex, Gemini, Copilot, Cursor (`cursor-agent`) and
OpenCode. `Enter` on one starts it in a new tab, as `:tabnew Claude` does:
the tab's shell is given the command, as if you had typed it.

A program that rings the bell, or sends a notification (OSC 9, 777 or 99),
while you look elsewhere turns its tab amber too.

## Config

Optional, in `~/.config/vilu/config.toml` (or under `$XDG_CONFIG_HOME`).
Every key vilu has is listed in [`src/keys.toml`](src/keys.toml); your file
changes them one by one, in the same format, and is read again whenever you
save it.

```toml
# The key in Ctrl-w's place in TERMINAL mode, as vim's 'termwinkey'.
termwinkey = "<C-a>"

[normal]                      # NORMAL mode
"o" = "open"                  # another key for an action
"<Space>r" = ":Review"        # keys in a row, running a command
"<C-o>" = ""                  # take a key away

[terminal]                    # TERMINAL mode; other keys are the program's
"<C-n>" = "leave_typing"

[prompts]                     # text a command types to the program, then Enter
Review = "Review the uncommitted changes and list anything risky."

[agents]                      # what `:tabnew Name` starts
Claude = "claude --model opus"  # change one's command
Copilot = ""                  # take one away
Mine = "my-agent --fast"     # add one; always listed
```

Keys are written as in vim: `<C-x>`, `<CR>`, `<Esc>`, `<Space>`, `<Tab>`.
A prompt's or an agent's name starts with a capital letter, as a command of your own does
in vim. Give keys under `[terminal]` a Ctrl key, as they are taken from what you
type. A mistake in the file is shown on the command line, and the keys stay
as they were.

## How it works

A server holds the tabs and draws every window; `vilu` is a thin client
that sends it keys and prints what it draws, as tmux does. The socket is
`/tmp/vilu-<uid>/socket`, in a folder only you can open. The tabs are saved
in `~/.local/state/vilu/tabs` (or under `$XDG_STATE_HOME`), each in the
folder its shell has got to: a new server opens them again, with a shell in
each. What ran in them is yours to start again, such as `claude --continue`.

```
src/
  main.rs            which role this process plays: client or server
  app.rs             the tabs and what each client sees; keys in, actions out
  config.rs          the keys, from keys.toml and your config file
  hooks.rs           install-hooks: agents' hooks set to say their state
  agents.rs          :agents, every tab's agent and the agents installed
  complete.rs        what Tab completes in the command line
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
    command_row.rs     the statusline, and the command line under it
    popup.rs           a popup menu, for what Tab completes
  session/           one tab
    terminal.rs        the pseudo-terminal its program runs in, and its screen
  server/            the app as a background process, and its clients
    serve.rs           runs the app, draws a frame for each attached client
    client.rs          a client: keys and size in, frames out
```

A release is a tag that matches the version in `Cargo.toml`:
`git tag v0.7.0 && git push origin v0.7.0` builds it for Linux and macOS,
x86-64 and ARM, and publishes it once every build is on it.

## Built with

[ratatui](https://ratatui.rs), [alacritty_terminal](https://crates.io/crates/alacritty_terminal),
[syntect](https://crates.io/crates/syntect) and [notify](https://crates.io/crates/notify).
Inspired by [herdr](https://github.com/ogulcancelik/herdr). Completely vibe
coded, by someone who lived in vim for years and stopped opening it when the
agents arrived.

## License

[MIT](LICENSE)

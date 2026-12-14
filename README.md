<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>A vim-inspired workspace for the age of agents.</b></p>

<p align="center"><a href="https://amirbilu.github.io/vilu/">amirbilu.github.io/vilu</a></p>

<p align="center">
  <a href="https://github.com/amirbilu/vilu/releases/latest"><img src="https://img.shields.io/github/v/release/amirbilu/vilu?color=7aa2f7" alt="Latest release"></a>
  <a href="https://github.com/amirbilu/vilu/actions/workflows/ci.yml"><img src="https://github.com/amirbilu/vilu/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-9ece6a" alt="MIT license"></a>
</p>

![Two Claude Code sessions in vilu, in two projects: asking each for a change, reading a diff, picking lines in it and sending them back to the agent, and switching between them](assets/demo.gif)

The agent is the editor now. vilu is everything around it:
[Claude Code](https://claude.com/claude-code) sessions in tabs, the files and
live diffs of their changes beside them, and any line you pick ready to put in
the prompt. All in your terminal, with vim's modes and keys.

**Run** agents side by side. **Read** what they changed. **Point** at a line.
**Ask** why, or for something better.

## Why vilu

- **Sessions as tabs.** Real terminals running Claude Code, in any folder.
  Quit, come back from anywhere, and every conversation is right where you
  left it. Sessions in one folder share its diff; `:worktree` gives a session
  a folder and a branch of its own.
- **No agent waits unnoticed.** A tab turns yellow and the bell rings when its
  agent stops while you are looking elsewhere.
- **Live, side-by-side diffs.** Every change since your branch left `main`,
  syntax highlighted, updating while the agent is still typing.
- **Point, then ask.** `V` to pick lines, `y` to yank, `p` to drop
  `@tally.py#L3-5` into the agent's prompt.
- **vim keys throughout.** Scrollback, files, changes, diffs: all buffers, all
  moved through with the motions your hands already know.
- **Small on purpose.** One binary, about 3,700 lines of Rust. No daemon, no
  tmux, no plugins, no config needed.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Needs [Claude Code](https://claude.com/claude-code) and `git`. Builds for Linux
(x86-64, ARM) and macOS (Apple silicon, Intel); or
`cargo install --git https://github.com/amirbilu/vilu`.

<details>
<summary>On macOS</summary>

- Colors need a terminal with 24-bit color: iTerm2, Ghostty, kitty, WezTerm,
  or Terminal.app from macOS 26.
- Turn on "Use Option as Meta key" for Claude Code's Option keys to arrive.
- A release downloaded with a browser is held back by Gatekeeper; the
  installer above is not. To let it run: `xattr -d com.apple.quarantine vilu`.

</details>

<details>
<summary>Options and uninstalling</summary>

- `VILU_INSTALL_DIR` installs somewhere other than `~/.local/bin`.
- `VILU_VERSION=v0.4.2` installs an older release.
- `VILU_ICONS=0` does without [Nerd Font](https://www.nerdfonts.com) icons.
- The open tabs are saved in `~/.local/state/vilu/tabs.json`. Delete that
  folder and the binary to uninstall.

</details>

## Use

```sh
vilu                                        # Claude Code, here
vilu claude --permission-mode acceptEdits   # started your way
```

The mode sits at the end of the tab row: **AGENT** while you type to Claude,
**NORMAL** to read, **VISUAL LINE** to pick, **COMMAND** for `:`.

| Key                     | Does                                              |
| ----------------------- | ------------------------------------------------- |
| `Ctrl-w N`              | stop typing, start reading                        |
| `Ctrl-w h` `l`          | to the window on the left, right                  |
| `i` `a`                 | back to typing                                    |
| `h j k l` `w b e` `0 $` | move; in a diff, `h l 0 $` slide long lines       |
| `gg` `G` `42G` `5j`     | jump; counts work                                 |
| `Ctrl-d` `Ctrl-u`       | half a page; in the agent, a page of its history  |
| `k` `j` at the edge     | in the agent, its history line by line            |
| `/` `n` `N`             | search the window; next, previous match           |
| `]c` `[c`               | next, previous change in a diff                   |
| `gt` `gT` `3gt`         | next, previous, third session                     |
| `Enter` `-`             | open what's under the cursor; up a folder         |
| `V` `y` `p`             | pick lines, yank them, put them in the prompt     |
| `:tabnew [dir]`         | new session, here or in `dir`                     |
| `:worktree branch`      | new session in a git worktree on `branch`         |
| `:files` `:changes`     | switch the side window                            |
| `:changes HEAD~1`       | compare with that commit; `:changes` to go back   |
| `:commit`               | ask the agent to commit and push                  |
| `Ctrl-o`                | back from a diff or file to the session           |
| `:42` `:q`              | go to a line; close the view, or quit             |

`Esc` belongs to the agent: it's how you stop Claude mid-task.

## Config

Optional, in `~/.config/vilu/config.toml`. Every key vilu has is listed in
[`src/keys.toml`](src/keys.toml); your file changes them one by one, in the
same format, and is read again whenever you save it.

```toml
# The key in Ctrl-w's place while you type to the agent, as vim's 'termwinkey'.
termwinkey = "<C-a>"

[normal]                      # Normal mode
"o" = "open"                  # another key for an action
"rr" = ":review"              # keys in a row, running a command
"<C-o>" = ""                  # take a key away

[agent]                       # while typing to the agent
"<C-n>" = "leave_typing"

[prompts]                     # text for the agent, by the command that sends it
review = "Review the uncommitted changes and list anything risky."
```

Keys are written as in vim: `<C-x>`, `<CR>`, `<Esc>`, `<Space>`, `<Tab>`.
With the file above, `:review` sends its text to the agent, as `:commit`
does, and `rr` in Normal mode does the same. Keys under `[agent]` are taken
from what you type to the agent, so give those a Ctrl key. A mistake in the
file is shown on the bottom row and the keys stay as they were.

## Built with

[ratatui](https://ratatui.rs), [alacritty_terminal](https://crates.io/crates/alacritty_terminal),
[syntect](https://crates.io/crates/syntect) and [notify](https://crates.io/crates/notify).
Inspired by [herdr](https://github.com/ogulcancelik/herdr). Completely vibe
coded, by someone who lived in vim for years and stopped opening it when the
agents arrived.

## License

[MIT](LICENSE)

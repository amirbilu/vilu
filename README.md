<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>vi, for the age of agents.</b></p>

<p align="center">
  <a href="https://github.com/amirbilu/vilu/releases/latest"><img src="https://img.shields.io/github/v/release/amirbilu/vilu?color=7aa2f7" alt="Latest release"></a>
  <a href="https://github.com/amirbilu/vilu/actions/workflows/ci.yml"><img src="https://github.com/amirbilu/vilu/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-9ece6a" alt="MIT license"></a>
</p>

![Two Claude Code sessions in vilu, in two projects: asking each for a change, reading a diff, picking lines in it and sending them back to the agent, and switching between them](assets/demo.gif)

Your agents write the code. You read it, point at what's wrong, and ask again.
vilu is built for that loop: [Claude Code](https://claude.com/claude-code)
sessions in tabs, their changes one keystroke away, on keys your hands already
know.

**Run** agents side by side. **Read** what they changed. **Point** at the lines.
**Ask** for what's next.

## Why vilu

- **Sessions as tabs.** Real terminals running Claude Code, in any folder.
  Quit, come back, and every conversation is right where you left it.
- **Live, side-by-side diffs.** Every change since your branch left `main`,
  syntax highlighted, updating while the agent is still typing.
- **Point, then ask.** `V` to pick lines, `y` to yank, `p` to drop
  `@tally.py#L3-5` into the agent's prompt.
- **One set of keys.** Scrollback, files, changes, diffs: all buffers, all
  moved through with the same vim motions.
- **Small on purpose.** One binary, about 3,300 lines of Rust. No daemon, no
  tmux, no plugins, no config file.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Needs [Claude Code](https://claude.com/claude-code) and `git`. Builds for Linux
(x86-64, ARM) and macOS (Apple silicon, Intel); or
`cargo install --git https://github.com/amirbilu/vilu`.

<details>
<summary>Options and uninstalling</summary>

- `VILU_INSTALL_DIR` installs somewhere other than `~/.local/bin`.
- `VILU_VERSION=v0.4.2` installs an older release.
- `VILU_ICONS=0` does without [Nerd Font](https://www.nerdfonts.com) icons.
- Tabs are saved per directory in `~/.local/state/vilu/`. Delete it and the
  binary to uninstall.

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
| `Ctrl-w .`              | a real `Ctrl-w`, for the agent                    |
| `i` `a`                 | back to typing                                    |
| `h j k l` `w b e` `0 $` | move                                              |
| `gg` `G` `42G` `5j`     | jump; counts work                                 |
| `Ctrl-d` `Ctrl-u`       | half a page                                       |
| `]c` `[c`               | next, previous change in a diff                   |
| `gt` `gT` `3gt`         | next, previous, third session                     |
| `Enter` `-`             | open what's under the cursor; up a folder         |
| `V` `y` `p`             | pick lines, yank them, put them in the prompt     |
| `:tabnew [dir]`         | new session, here or in `dir`                     |
| `:files` `:changes`     | switch the side window                            |
| `:42` `:q`              | go to a line; close the view, or quit             |

`Esc` belongs to the agent: it's how you stop Claude mid-task.

## Built with

[ratatui](https://ratatui.rs), [alacritty_terminal](https://crates.io/crates/alacritty_terminal),
[syntect](https://crates.io/crates/syntect) and [notify](https://crates.io/crates/notify).
Inspired by [herdr](https://github.com/ogulcancelik/herdr). Completely vibe
coded, by someone who lived in vim for years and stopped opening it when the
agents arrived.

## License

[MIT](LICENSE)

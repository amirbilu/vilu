<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>A vim-inspired agent multiplexer.</b></p>

Coding agents in tabs, with their files and live diffs beside them. vim keys,
and a server that keeps them running when you close the window.

![Two Claude Code sessions in vilu: starting them from the agents list, seeing both finish, reading one's diff, picking lines in it and sending them back to the agent](assets/demo.gif)

- **Any agent.** Each tab is your shell; run Claude Code, Codex or anything
  else in it, or `:tabnew Claude`.
- **Know who needs you.** A tab turns amber when its agent waits or finishes.
  `]w` jumps there.
- **Detach.** `:detach`, and the agents keep working. Tabs survive a reboot.
- **Live diffs**, side by side, highlighted, updating as the agent types.
- **Point, then ask.** `V` `y` `p` puts `src/app.rs:3-5` in the prompt.
- **One binary.** No plugins, no config needed.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
vilu install-hooks claude   # and/or codex: lets tabs know the agent's state
```

Linux and macOS. Or `cargo install --locked --path .` in a clone.

<details>
<summary>Options, macOS, uninstalling</summary>

- `VILU_INSTALL_DIR` (default `~/.local/bin`), `VILU_VERSION=v0.6.0`,
  `VILU_ICONS=0` without a [Nerd Font](https://www.nerdfonts.com).
- macOS: use a 24-bit color terminal, and "Option as Meta" for agents'
  Option keys. A tab follows `cd` only if the shell prints OSC 7.
- Uninstall: delete the binary, `~/.local/state/vilu`, and the hooks.

</details>

<details>
<summary>Coming from vilu 0.6</summary>

0.7 is a new vilu. Start agents with `:tabnew Claude`, leave with `:detach`.
In the config, `[nmap]`/`[amap]` are now `[normal]`/`[terminal]`.

</details>

## Use

```sh
vilu          # attach (starts the server)
vilu ls       # tabs and what each agent is doing
vilu kill     # stop everything
```

| Key                        | Does                                         |
| -------------------------- | -------------------------------------------- |
| `Ctrl-w N`, `i`            | NORMAL mode; back to typing                  |
| `Ctrl-w h` `l` `w`         | switch window                                |
| `Ctrl-w .`                 | send `Ctrl-w` to the program                 |
| `gt` `gT` `3gt`            | tabs                                         |
| `]w` `[w`                  | next, previous tab that needs you            |
| `]c` `[c`                  | next, previous change                        |
| `V` `y` `p`                | pick lines, yank, put in the prompt          |
| `Enter` `-` `Ctrl-o`       | open; up a folder; back to the program       |
| `:tabnew [Agent] [dir]`    | new tab                                      |
| `:worktree branch [Agent]` | new tab in a git worktree                    |
| `:agents`                  | every agent, and the ones installed          |
| `:files` `:changes [rev]`  | side column                                  |
| `:q` `:q!` `:detach`       | close; force; leave                          |

Plus the usual motions, counts, `/` search, and `Tab` completion. `Esc` goes
to the agent.

## Agents

A tab learns its agent's state from the terminal progress bar (OSC 9;4), or
from hooks running `vilu set-state working|waiting|done [message]`.
`install-hooks claude` adds them to `~/.claude/settings.json`;
`install-hooks codex` sets `notify` in `~/.codex/config.toml`. Outside vilu
they do nothing. A bell or notification in a background tab turns it amber
too.

## Config

Optional: `~/.config/vilu/config.toml`, reloaded on save. Defaults are in
[`src/keys.toml`](src/keys.toml).

```toml
termwinkey = "<C-a>"          # instead of Ctrl-w while typing

[normal]
"o" = "open"
"<Space>r" = ":Review"
"<C-o>" = ""                  # unbind

[terminal]
"<C-n>" = "leave_typing"

[prompts]                     # :Review types this to the agent
Review = "Review the uncommitted changes and list anything risky."

[agents]                      # what :tabnew Name runs
Claude = "claude --model opus"
Copilot = ""                  # hide
Mine = "my-agent --fast"
```

## How it works

Like tmux: a server holds the tabs and draws; `vilu` is a thin client. On
restart, tabs reopen in their folders with a fresh shell; restart the agent
yourself (`claude --continue`). Release: push a tag matching `Cargo.toml`'s
version.

## Built with

[ratatui](https://ratatui.rs), [alacritty_terminal](https://crates.io/crates/alacritty_terminal),
[syntect](https://crates.io/crates/syntect) and [notify](https://crates.io/crates/notify).
Inspired by [herdr](https://github.com/ogulcancelik/herdr). Completely vibe
coded, by someone who lived in vim for years and stopped opening it when the
agents arrived.

## License

[MIT](LICENSE)

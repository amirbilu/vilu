<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>A vim-inspired agent multiplexer.</b></p>

Coding agents in tabs, with their files and live diffs beside them. vim keys,
and a server that keeps them running when you close the window.

![Two Claude Code sessions in vilu: starting them from the agents list, seeing both finish, reading one's diff, picking lines in it and sending them back to the agent](assets/demo.gif)

- **Claude Code, Codex, OpenCode.** Each tab is your shell: `:tabnew Claude`,
  or run any agent in it yourself.
- **Know who needs you.** A tab turns amber when its agent waits or finishes.
  `]w` jumps there.
- **Detach.** `:detach`, and the agents keep working. After a reboot, each
  tab comes back with its agent's conversation.
- **Live diffs**, side by side, highlighted, updating as the agent types.
- **Point, then ask.** `V` `y` `p` puts `src/app.rs:3-5` in the prompt.
- **One binary.** No plugins, no config needed.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Then, for each agent you use:

| Agent       | Setup                        | Tab shows working / waiting / done | Resumed after a reboot |
| ----------- | ---------------------------- | ---------------------------------- | ---------------------- |
| Claude Code | `vilu install-hooks claude`  | yes                                | yes                    |
| Codex       | `vilu install-hooks codex`   | yes                                | yes                    |
| OpenCode    | none needed                  | no                                 | when started with `:tabnew OpenCode` |

Codex asks you once to trust the new hooks.

Linux and macOS. Or `cargo install --locked --path .` in a clone.

<details>
<summary>Options, macOS, uninstalling</summary>

- `VILU_INSTALL_DIR` (default `~/.local/bin`), `VILU_VERSION=v0.6.0`,
  `VILU_ICONS=0` without a [Nerd Font](https://www.nerdfonts.com).
- macOS: use a 24-bit color terminal, and "Option as Meta" for agents'
  Option keys. A tab follows `cd` only if the shell prints OSC 7.
- Uninstall: delete the binary, `~/.local/state/vilu`, and the `vilu hook`
  entries in `~/.claude/settings.json` and `~/.codex/hooks.json`.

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
| `:help`                    | all of this, inside vilu                     |

Plus the usual motions, counts, `/` search, and `Tab` completion. `Esc` goes
to the agent.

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
Codex = ""                    # hide
Mine = "my-agent --fast"
```

## Built with

[ratatui](https://ratatui.rs), [alacritty_terminal](https://crates.io/crates/alacritty_terminal),
[syntect](https://crates.io/crates/syntect) and [notify](https://crates.io/crates/notify).
Inspired by [herdr](https://github.com/ogulcancelik/herdr).

## License

[MIT](LICENSE)

<p align="center"><img src="assets/logo.svg" alt="vilu" width="300"></p>

<p align="center"><b>A vim-inspired agent multiplexer.</b></p>

Run your coding agents side by side, see what each one changed, and point at
the lines you want to talk about. One terminal, and the keys your hands
already know.

![Two Claude Code sessions in vilu: starting them from the agents list, seeing both finish, reading one's diff, picking lines in it and telling the agent what to change about them](assets/demo.gif)

- **Every agent in its own tab.** Claude Code, Codex and OpenCode, each in its
  own interface. `:tabnew Claude` starts one.
- **Know who needs you.** A tab turns amber the moment its agent finishes or
  asks for permission, and your terminal rings once if you were looking
  elsewhere. `]w` takes you there.
- **See what they're doing.** `:agents` shows them all at a glance: running
  `cargo test`, editing `src/app.rs`, waiting on you.
- **Read the change as it's made.** Live side-by-side diffs, highlighted.
- **Read the pull request before it is one.** `:changes` lists everything
  since the branch left `main`, committed or not.
- **Point, then ask.** Pick lines of a diff with `V`, type `:` and what you
  think of them, and the agent gets the lines and your words while you keep
  reading. `y` `p` drops `src/app.rs:3-5` into its prompt instead.
- **Walk away.** `:detach`, and the agents keep working. Reboot, and every
  tab comes back with its conversation. A bug in vilu costs one keypress, not
  your agents.
- **One binary.** No plugins, nothing to configure.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Then, for each agent you use:

| Agent       | Setup                        | Tab shows working / waiting / done | Resumed after a reboot |
| ----------- | ---------------------------- | ---------------------------------- | ---------------------- |
| Claude Code | none needed                  | yes                                | yes                    |
| Codex       | `vilu hooks install codex`   | yes                                | yes                    |
| OpenCode    | none needed                  | no                                 | when started with `:tabnew OpenCode` |

Codex asks you once to trust the new hooks.

Linux and macOS. Or with cargo:
`cargo install --locked --git https://github.com/amirbilu/vilu`

<details>
<summary>Options, macOS, uninstalling</summary>

- `VILU_INSTALL_DIR` (default `~/.local/bin`), `VILU_VERSION=v0.7.4`,
  `VILU_ICONS=0` without a [Nerd Font](https://www.nerdfonts.com).
- macOS: use a 24-bit color terminal, and "Option as Meta" for agents'
  Option keys.
- Uninstall: `vilu hooks uninstall codex`, and `vilu skill uninstall` if you
  installed it, then delete the binary and `~/.local/state/vilu`.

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
vilu restart  # after an upgrade: waits for working agents, then the new version; they resume
```

If vilu hits a bug, it says so and keeps going, and writes it to
`~/.local/state/vilu/log`. Attaching that to an issue helps a lot.

Agents can be driven from a script, or from another agent:

```sh
vilu tab new Codex ~/api                           # prints the new tab's number
vilu tab send 2 "Review the uncommitted changes"   # tab 2, or its folder's name
vilu tab wait 2    # until it's done, then a line of what it said; exits 2 if it needs you
vilu tab capture 2 # the text on its screen; -a with what scrolled off
vilu tab close 2   # -f if something still runs there
```

Anything running as you can do this, as with `tmux send-keys`. `vilu skill
install` teaches Claude Code, Codex and OpenCode these commands, so one agent
can hand work to another.

An agent that reports its own status with OSC 7501, as newer Claude Code
does, needs no hooks for its tab to show it.

| Key                        | Does                                         |
| -------------------------- | -------------------------------------------- |
| `Ctrl-w N`, `i`            | NORMAL mode; back to typing                  |
| `Ctrl-\ Ctrl-n`            | NORMAL mode, as in Neovim                    |
| `Ctrl-w h` `l` `w`         | switch window                                |
| `Ctrl-w .`                 | send `Ctrl-w` to the program                 |
| `gt` `gT` `3gt`            | tabs                                         |
| `Ctrl-w gt` `gT` `3gt` `:` | tabs and commands while typing to the agent  |
| `]w` `[w`                  | next, previous tab that needs you            |
| `]c` `[c`                  | next, previous change                        |
| `V` `y` `yy` `p`           | pick lines, yank, put in the prompt          |
| `V` `:` text               | say it to the agent about the lines; stay    |
| `Enter` `-` `Ctrl-o`       | open; up a folder; back to the program       |
| `:tabnew [Agent] [dir]`    | new tab                                      |
| `:worktree branch [Agent]` | new tab in a git worktree                    |
| `:agents`                  | every agent, and the ones installed          |
| `:files` `:changes`        | side column: files, or the branch's changes  |
| `:changes rev`             | compare with a commit; `main...` as in git   |
| `:q` `:q!` `:detach`       | close; force; leave                          |
| `:qa` `:qa!`               | close everything                             |
| `:help`                    | all of this, inside vilu                     |

Plus vim's keys for reading: `hjkl`, `gg` `G`, `Ctrl-d` `Ctrl-u` `Ctrl-f`
`Ctrl-b`, `{` `}`, `H` `M` `L`, `zz` `zt` `zb`, `/` `?` `n` `N` `*` `#`,
counts, and `Tab` completion. `Esc` goes to the agent.

vilu is for reading and pointing, not editing: no operators, no text
objects, no splits.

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
Inspired by [herdr](https://github.com/herdrdev/herdr).

## License

[MIT](LICENSE)

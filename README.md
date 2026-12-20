<p align="center"><img src="assets/logo.svg" alt="vilu" width="300"></p>

<p align="center"><b>A vim-inspired agent multiplexer.</b></p>

A small terminal tool to make vim users feel at home with coding agents.
Claude Code, Codex and OpenCode run in tabs; you read their diffs and point
at lines with vim's keys, then `:detach` and come back later.

![Two Claude Code sessions in vilu: starting them from the agents list, seeing both finish, reading one's diff, picking lines in it and telling the agent what to change about them](assets/demo.gif)

- **Tabs.** `:tabnew Claude` starts an agent in a new tab, in its own
  interface. `:worktree fix-parser Claude` gives it a branch of its own.
- **Waiting.** A tab turns amber when its agent is done or asks for
  permission, and the terminal rings once if you are elsewhere. `]w` goes there. `:agents` lists
  what each one is doing: `cargo test`, editing `src/app.rs`, waiting.
- **Diffs.** Side by side, updated as the agent edits. `:changes` lists
  everything since the branch left `main`, committed or not.
- **Point.** `V` picks lines of a diff, `:` sends them to the agent with
  your note, and you keep reading. `y` `p` puts `src/app.rs:3-5` in its
  prompt instead.
- **Detach.** `:detach`, and the agents keep running. After a reboot every
  tab comes back with its conversation.
- **One binary.** No plugins, no config needed.

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

Then, for each agent you use:

| Agent       | Setup                        | Tab shows working / waiting / done | Resumed after a reboot |
| ----------- | ---------------------------- | ---------------------------------- | ---------------------- |
| Claude Code | `vilu hooks install claude`  | yes                                | yes                    |
| Codex       | `vilu hooks install codex`   | yes                                | yes                    |
| OpenCode    | none needed                  | no                                 | when started with `:tabnew OpenCode` |

Codex asks you once to trust the new hooks.

Linux and macOS. Or with cargo:
`cargo install --locked --git https://github.com/amirbilu/vilu`

<details>
<summary>Options, macOS, uninstalling</summary>

- `VILU_INSTALL_DIR` (default `~/.local/bin`), `VILU_VERSION=v0.7.7`,
  `VILU_ICONS=0` without a [Nerd Font](https://www.nerdfonts.com).
- macOS: use a 24-bit color terminal, and "Option as Meta" for agents'
  Option keys.
- Uninstall: `vilu hooks uninstall claude` (and `codex`), and `vilu skill
  uninstall` if you installed it, then delete the binary and `~/.local/state/vilu`.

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

A bug in vilu costs one action, not your agents: it says so, keeps going,
and writes it to `~/.local/state/vilu/log`. Please attach that to an issue.

Agents can be driven from a script, or from another agent:

```sh
t=$(vilu tab new Codex ~/api -p "Review the uncommitted changes")  # prints the tab's id, as %7
vilu tab wait $t --timeout 9m  # until it's done: 0, 2 it needs you, 3 it closed or its agent left, 4 the timeout passed
vilu tab diff $t               # what it changed since its branch left main; --stat for the files
vilu tab capture $t            # the text on its screen; -a with what scrolled off
vilu tab send $t "And the tests?"                   # a tab is its id, its number or its folder's name
vilu tab switch $t             # show it in every attached window, as gt goes to it
vilu tab close $t              # -f if something still runs there
```

`-p` is given to the agent once it can take a prompt. `-w branch` opens the
tab in a new git worktree, so several agents can try the same thing:
`vilu tab wait $a $b $c` waits for all of them, `--any` for the first.
`vilu ls --json` and `vilu tab show` say what each one is doing, where, and
which files it changed; fields are only ever added to the JSON.

Anything running as you can do this, as with `tmux send-keys`. `vilu skill
install` teaches the agents these commands, so one can hand work to another.
A tab an agent opened opens none itself, and nothing is typed to an agent
that waits for you: `vilu tab send` to it ends with 2, as `vilu tab wait`
does.

Every command is called the same way. Options go before or after the rest,
and `-a`, `-f`, `-p` and `-w` are also `--all`, `--force`, `--prompt` and
`--worktree`. An option a command does not know is an error, as is a word
too many, and the error says how the command is called; `--` ends the
options, for a name that starts with a dash. What follows the tab in
`vilu tab send` is its text, whatever it starts with. With no text, or `-`
for it or for `-p`'s prompt, that is read from stdin. A command ends with 0,
or with 1 and says why on stderr; only `tab wait` and `tab send` end with
more. `vilu --help` lists them all.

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

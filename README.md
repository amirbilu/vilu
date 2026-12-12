<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

<p align="center"><b>vi, for the age of agents.</b></p>

![Two Claude Code sessions in vilu, in two projects: asking each for a change, reading a diff, picking lines in it and sending them back to the agent, and switching between them](assets/demo.gif)

I lived in vim for years. Then coding agents showed up, and I stopped opening
it. vilu is what I wanted in its place:
[Claude Code](https://claude.com/claude-code) sessions in tabs, with the files
and changes they produce one keystroke away, on keys my hands already know.

Inspired by [herdr](https://github.com/ogulcancelik/herdr), plus the things I
went looking for there and didn't find. Completely vibe coded.

## The idea

Keep it simple, keep it short, depend on nothing.

One binary, and only about 3,700 lines of Rust behind it, tests not counted.
No server in the background, no tmux underneath, no plugins, no config file.
Just `git` and the agent you were going to run anyway.

## What you get

- **Sessions as tabs.** Each tab is a real terminal running Claude Code. Quit,
  come back, and every conversation is where you left it.
- **Sessions anywhere.** Start one in any folder without leaving vilu. A tab
  in another folder is labelled with it, as in `2 api: claude`.
- **Changes.** Every file that differs from where your branch left `master` or
  `main`, committed or not.
- **Side-by-side diffs.** Before on the left, now on the right, syntax
  highlighted, and keeping up while the agent is still editing.
- **Point, then ask.** Pick lines in a diff or a file with `V`, press `>`, and
  the agent's prompt has `@tally.py#L3-5` in it, waiting for what you want
  done with them.
- **Files.** The directory tree, one key away. Pick a file and read it without
  leaving the session.
- **One set of keys.** The agent's scrollback, the tree, the changes, a diff:
  each is a buffer in a window, and the same vim motions move through them all.

## Install it

You need [Claude Code](https://claude.com/claude-code) and `git` on your
`PATH`. Then:

```sh
curl -fsSL https://raw.githubusercontent.com/amirbilu/vilu/master/install.sh | sh
```

That puts the latest release, one binary, in `~/.local/bin`. There are builds
for Linux (x86-64 and ARM, static, so any distro) and macOS (Apple silicon and
Intel). Set `VILU_INSTALL_DIR` to put it elsewhere, or `VILU_VERSION` (as in
`v0.1.0`) for an older release. Anywhere else, build it yourself with
`cargo install --git https://github.com/amirbilu/vilu`.

To uninstall, delete the binary, and `~/.local/state/vilu/` if you want the
saved tabs gone too.

## Run it

```sh
vilu                                          # Claude Code, in the current directory
vilu claude --permission-mode acceptEdits     # the same, started your way
vilu --version
```

Claude Code is the only agent supported for now. Others may come later.

It wants a terminal with 24-bit color and a
[Nerd Font](https://www.nerdfonts.com) for the icons (`VILU_ICONS=0` to do
without). Built and used on Linux; the macOS builds are new and untried. Tabs
are remembered per directory, under `~/.local/state/vilu/` (or
`$XDG_STATE_HOME/vilu/`).

## Keys

vim's own, as it has them for a terminal in a window. While you type to the
agent, the tab row says `-- TERMINAL --` and every key goes to the agent, but
`Ctrl-\`: the key after it is for vilu, as `Ctrl-w` is in vim. Press it twice
to send a real `Ctrl-\` through.

| While typing, after `Ctrl-\` |                                       |
| ---------------------------- | ------------------------------------- |
| `Ctrl-n` or `N`              | stop typing: Normal mode, to read     |
| `h` `j` `k` `l` `w`          | to the window that way, the next one  |
| `gt` `gT`                    | next, previous session                |
| `:`                          | a command, as below                   |

| In Normal mode               |                                              |
| ---------------------------- | -------------------------------------------- |
| `h` `j` `k` `l` `0` `$`      | move                                         |
| `gg` `G` `5j` `42G` `50%`    | top, bottom; a number first: how many, which |
| `Ctrl-d` `Ctrl-u`            | half a page down, up                         |
| `Ctrl-f` `Ctrl-b`            | a page down, up                              |
| `Ctrl-e` `Ctrl-y`            | scroll a line                                |
| `zz` `zt` `zb` `H` `M` `L`   | put the cursor's row; go to the one in view  |
| `/` `?` `n` `N`              | search down, up; again                       |
| `]c` `[c` `]f` `[f`          | in a diff: next, last change; next file      |
| `Ctrl-w` then `h j k l w`    | to another window                            |
| `gt` `gT` `3gt`              | next, previous, third session                |
| `i` or `a`                   | back to typing                               |
| `Enter` or `o`               | open the file, diff or tab under the cursor  |
| `q` or `ZZ`                  | close the file or diff, or stop reading      |
| `V` then `>`                 | pick lines, send them to the agent           |
| `e`                          | edit the file in `$EDITOR`, at that line     |
| `f` `c`                      | in the side column: files, changes           |
| `-` `s`                      | in the files: parent folder; session there   |

| Commands             |                                                 |
| -------------------- | ----------------------------------------------- |
| `:tabnew`            | new session, in a folder you pick               |
| `:tabnew src`        | new session in that folder                      |
| `:tabn` `:tabp`      | next, previous session                          |
| `:tabc`              | end the session                                 |
| `:q`                 | close the file or diff                          |
| `:qa`                | quit vilu; the sessions come back next time     |
| `:42`                | go to a line                                    |

`:tabnew` opens a box that lists the folders matching what you type. `Ctrl-j`
and `Ctrl-k` pick one, `Ctrl-l` or `Tab` steps in, `Ctrl-h` steps back out,
`Enter` starts the session there and `Esc` gives up.

## Under the hood

Rust, with [ratatui](https://ratatui.rs) and crossterm drawing the interface,
[alacritty_terminal](https://crates.io/crates/alacritty_terminal) running the
terminals, [syntect](https://crates.io/crates/syntect) coloring the code and
[notify](https://crates.io/crates/notify) watching the files.

## License

[MIT](LICENSE)

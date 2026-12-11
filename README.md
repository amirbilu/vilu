<p align="center"><img src="assets/logo.png" alt="The vilu logo" width="160"></p>

# vilu

vi, for the age of agents.

I lived in vim for years. Then coding agents showed up, and I stopped opening
it. vilu is what I wanted in its place: a terminal where
[Claude Code](https://claude.com/claude-code) sessions sit in tabs, and the
files and changes they produce are one keystroke away, on keys my hands
already know.

It is inspired by [herdr](https://github.com/ogulcancelik/herdr), and adds the
things I went looking for there and didn't find. It is also completely vibe
coded.

![Two Claude Code sessions in vilu, in two projects: asking each for a change, switching between them, and reading a diff](assets/demo.gif)

## The idea

Keep it simple, keep it short, and depend on nothing.

vilu is one binary. There is no server running in the background, no tmux
underneath, no plugins and no config file. It leans only on what is already on
your machine: `git`, and the agent you were going to run anyway. The Rust
crates it is built from are compiled in, so there is nothing to install beside
it.

## What you get

- **Sessions as tabs.** Each tab is a real terminal running Claude Code. Quit,
  come back, and the tabs are where you left them, each conversation resumed.
- **A list of changes.** Every file that differs from where your branch left
  `master` or `main`, committed or not, under the project, the branch and a
  count.
- **A side-by-side diff.** The original on the left, the file as it is now on
  the right, syntax highlighted. It opens at the first change and keeps up
  while the agent is still editing.
- **Files.** Press `f` and the changes give way to the directory tree. Pick a
  file to read it, highlighted, without leaving the session.
- **One set of keys.** Everything on screen is a buffer in a window: the
  agent's scrollback, the tree, the changes, a diff. The same motions move
  through all of them.

## Run it

```sh
cargo run                                               # Claude Code, in the current directory
cargo run -- claude --permission-mode acceptEdits       # the same, started your way
```

Claude Code is the only agent vilu supports for now. Support for other agents
may be added in the future. Another program given in its place does run in the
tabs, as in any terminal, but nothing is done to bring its conversations back.

It wants a terminal with 24-bit color, and a
[Nerd Font](https://www.nerdfonts.com) for the icons (`VILU_ICONS=0` if you
would rather not). It was built and is used on Linux, and has not
been tried anywhere else.

Tabs are remembered per directory, under `~/.local/state/vilu/`. `Ctrl-b q`
quits, and vilu also ends when the last session does.

## Keys

Where you are decides what your keys do.

- **In a session,** every key goes to the agent, as in any terminal.
- **Everywhere else** (the side column, an open diff or file, the tab row)
  keys move you around, as in vim. Go there with `Ctrl-b l`, come back with
  `Ctrl-b h`.
- **To scroll back** through what a session printed, press `Ctrl-b [`. The
  cursor becomes a steady block and the same vim keys work. `i` returns you
  to typing.

`Ctrl-b` is the prefix, as in tmux: it means the next key is for vilu, not
for the session. A small `^b` shows while it waits; press it twice to send a
real `Ctrl-b` through.

| After `Ctrl-b`  |                                         |
| --------------- | --------------------------------------- |
| `h` `j` `k` `l` | move to the window in that direction    |
| `o`             | move to the next window                 |
| `c`             | new session                             |
| `C`             | new session in a directory you type     |
| `d`             | end the current session                 |
| `n` `p`         | next, previous session                  |
| `1`–`9`         | go to that session                      |
| `t`             | flip the side column: changes or files  |
| `[` or `Esc`    | scroll back through the session         |
| `q`             | quit vilu; the tabs come back next time |

| Outside a session, or scrolling back |                                             |
| ------------------------------------ | ------------------------------------------- |
| `h` `j` `k` `l` `0` `$`              | move                                        |
| `gg` `G` `Ctrl-d` `Ctrl-u`           | top, bottom, half a page down and up        |
| `Ctrl-w` then `h j k l w`            | move between windows                        |
| `i` or `a`                           | back to typing in the session               |
| `Enter` or `o`                       | open the file, diff or tab under the cursor |
| `q`                                  | close the file or diff                      |
| `f` `c`                              | in the side column: files, changes          |
| `-`                                  | in the files: up to the parent folder       |
| `s`                                  | in the files: new session in that folder    |

`Ctrl-b C` asks for a directory in a box over the session, starting from the
current session's, and lists the folders that match as you type. `Ctrl-j` and
`Ctrl-k` pick one from the list, `Ctrl-l` steps into it and `Ctrl-h` back out.
`Tab` completes, `Enter` starts the session in the picked folder, or else the
typed one, and `Esc` gives up. A tab for a session somewhere other than where
vilu was started is labelled with its folder, as in `2 api: claude`.

## Under the hood

Rust, with [ratatui](https://ratatui.rs) and crossterm drawing the interface,
[alacritty_terminal](https://crates.io/crates/alacritty_terminal) running the
terminals inside it, [syntect](https://crates.io/crates/syntect) coloring
the code, and [notify](https://crates.io/crates/notify) watching the files, so
that the changes and the tree keep up without being read over and over.

## License

[MIT](LICENSE)

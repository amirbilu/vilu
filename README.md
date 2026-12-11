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

```
 1 ✳ fix the parser │ 2 ✳ Claude Code │ +        │ vilu   master    3 changes
                                                  │ M  app.rs  src/
  (the agent)                                     │ M  ui.rs  src/
                                                  │ ?  README.md
                                                  │
                                                  │ f files
```

## The idea

Keep it simple, keep it short, and depend on nothing.

vilu is one binary. There is no server running in the background, no tmux
underneath, no plugins and no config file. It leans only on what is already on
your machine: `git`, and the agent you were going to run anyway. The Rust
crates it is built from are compiled in, so there is nothing to install beside
it.

## What you get

- **Sessions as tabs.** Each tab is a real terminal running Claude Code, or
  any other program you start it with. Quit, come back, and the tabs are where
  you left them, each conversation resumed.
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
cargo run             # Claude Code, in the current directory
cargo run -- fish     # or anything else as the session
```

It wants a terminal with 24-bit color, and a
[Nerd Font](https://www.nerdfonts.com) for the icons (`VILU_ICONS=0` if you
would rather not). It was built and is used on Linux; following a session's
directory relies on `/proc`.

Tabs are remembered per directory, under `~/.local/state/vilu/`. vilu ends
when the last session does.

## Keys

`Ctrl-b` is the prefix, as in tmux. A small `^b` shows while it waits for the
next key; press it twice to send a real `Ctrl-b` through to the session.

| After `Ctrl-b`  |                                              |
| --------------- | -------------------------------------------- |
| `h` `j` `k` `l` | move to the window in that direction         |
| `o`             | move to the next window                      |
| `c`             | new session                                  |
| `n` `p`         | next, previous session                       |
| `1`–`9`         | go to that session                           |
| `t`             | flip the side column: changes or files       |
| `[` or `Esc`    | Normal mode: scroll back through the session |

| In Normal mode             |                                             |
| -------------------------- | ------------------------------------------- |
| `h` `j` `k` `l` `0` `$`    | move                                        |
| `gg` `G` `Ctrl-d` `Ctrl-u` | top, bottom, half a page down and up        |
| `Ctrl-w` then `h j k l w`  | move between windows                        |
| `i` or `a`                 | back to typing in the session               |
| `Enter` or `o`             | open the file, diff or tab under the cursor |
| `q`                        | close the file or diff                      |
| `f` `c`                    | in the side column: files, changes          |
| `-`                        | in the files: up to the parent folder       |

## Under the hood

Rust, with [ratatui](https://ratatui.rs) and crossterm drawing the interface,
[alacritty_terminal](https://crates.io/crates/alacritty_terminal) running the
terminals inside it, and [syntect](https://crates.io/crates/syntect) coloring
the code.

## License

[MIT](LICENSE)

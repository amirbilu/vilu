---
name: vilu
description: Start other coding agents (Claude Code, Codex, OpenCode) in tabs of vilu, the user's terminal agent multiplexer, hand them work, wait for them and read what they changed and said, with the `vilu` command. Use when the VILU_TAB environment variable is set and the user asks to run work in another agent or tab, to try something several ways in parallel, to check on or wait for another tab's agent, or to read what one shows or changed, or to be shown a tab; or whenever the user mentions vilu tabs.
---

# vilu

vilu runs coding agents side by side, one per tab, and the user watches every tab. If `VILU_TAB` is set, you are in one of them, and your own tab is `%$VILU_TAB`: vilu refuses to send to it, wait on it or close it.

Name a tab by its id, as `%7`: it keeps that while it is open. The user sees tabs by number and folder name, which `vilu` also takes, but a number goes down when a tab before it closes: use ids in commands, and say the number to the user. `vilu ls --json` gives both.

## Commands

```sh
vilu ls --json                       # every tab: id, number, name, agent, state, said, cwd, parent, git
vilu tab new [Agent] [dir] [-w branch] [-p text]
                                     # a tab here or in dir, or in a new git worktree of branch,
                                     # starting Agent; -p is its first prompt (-p - reads stdin);
                                     # prints its id, as %7
vilu tab send <tab> [text]           # prompt an agent that is done; with no text, or -, from stdin
vilu tab wait <tab>... [--any] [--timeout 9m]
vilu tab show <tab> [--json]         # its agent, state, folder, branch and changed files
vilu tab diff <tab> [rev] [--stat]   # what changed there since its branch left main, or since rev
vilu tab capture <tab> [-a]          # the text on its screen; -a adds what scrolled off the top
vilu tab switch <tab>                # show that tab to the user, in every window they have open on vilu
vilu tab close <tab> [-f]            # close it; -f even if a program still runs there
```

Options go before or after the rest, and one a command does not know is an error that says how the command is called. What follows the tab in `tab send` is its text, whatever it starts with. A long prompt is best piped in: `vilu tab new Claude -p - <prompt.md`.

Agents are named as `vilu ls` and `:agents` list them: `Claude`, `Codex`, `OpenCode`, or one the user added to their config.

## Handing work to another agent

1. `t=$(vilu tab new Claude -w fix-parser -p "$prompt")`. vilu gives the prompt to the agent once it has started: do not wait or look first. The other agent knows nothing of this conversation, so the prompt says everything: the goal, the files, what done means.
2. `vilu tab wait $t --timeout 9m`. Keep the timeout under your own limit for one command; on 4 it is still working, so wait again.
3. `vilu tab diff $t` for what it changed, `vilu tab capture $t` for what it said (`-a` for more than one screen).

For several at once, give each its own `-w` branch, then `vilu tab wait $a $b $c`, which prints one line a tab: the tab, its state, what it said. A worktree starts from the last commit: commit first what the others must see.

## What the answers mean

`tab wait` ends with:

- 0: done.
- 2: one **waits for the user**, for a permission or a question. Do not answer for them, and vilu types nothing there: `tab send` to it also ends with 2. Tell the user which tab, by number, and what `vilu tab capture` shows there.
- 3: one closed, or its agent left before it was done.
- 4: the timeout passed.

Anything else that goes wrong ends with 1, and says why on stderr.

`tab send` refuses while the agent is working: wait first. `tab wait` refuses a tab whose agent has never said what it is doing (no hooks and no status of its own): look at it with `vilu tab capture` instead. `tab close` refuses while a program runs in the tab.

## Rules

- Open tabs only when the user asked for work in another agent or for alternatives, and no more than the task needs. A tab you opened cannot open tabs of its own, and you can have 8 open at once.
- Agents in the same folder share its files: give each one that edits a worktree of its own (`-w`).
- Before `tab send`, see that `running` is true in `vilu ls --json`: with no agent in front, the text goes to the tab's shell as a command.
- Close the tabs you opened once their work is read, unless the user wants to look. Only use `-f` on tabs you opened. Leave worktrees and branches for the user, and say where they are.
- The user sees every tab. Don't type into a tab the user is working in.
- `tab switch` moves what the user is looking at, and they may be typing: use it only when they asked to be shown a tab. To say that a tab needs them, tell them its number instead; vilu already marks it.

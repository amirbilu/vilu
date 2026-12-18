---
name: vilu
description: Start other coding agents (Claude Code, Codex, OpenCode) in tabs of vilu, the user's terminal agent multiplexer, hand them work, wait for them and read their screens, with the `vilu` command. Use when the VILU_TAB environment variable is set and the user asks to run work in another agent or tab, to check on or wait for another tab's agent, or to read what one shows; or whenever the user mentions vilu tabs.
---

# vilu

vilu runs coding agents side by side, one per tab, and the user watches every tab. If `VILU_TAB` is set, you are in one of them, and its value is your own tab's number: never send to it, wait on it or close it.

A tab is named by its number or its folder's name, as `vilu ls` shows them.

## Commands

```sh
vilu ls                          # every tab: number, folder, working/waiting/done, its last line
vilu tab new [Agent] [dir]       # a new tab in dir (default: here), starting Agent; prints its number
vilu tab send <tab> [text]       # type text to its agent and press Enter; with none, from stdin
vilu tab wait <tab>              # block until its agent stops working; prints its last line
vilu tab capture <tab> [-a]      # the text on its screen; -a adds what scrolled off the top
vilu tab close <tab> [-f]        # close it; -f even if a program still runs there
```

Agents are named as `vilu ls` and `:agents` list them: `Claude`, `Codex`, `OpenCode`, or one the user added to their config.

## Handing work to another agent

1. `n=$(vilu tab new Claude ../other-repo)`. The agent takes a few seconds to start: run `vilu tab capture $n` until its input box shows before sending.
2. `vilu tab send $n "Run the tests and fix what fails"`. For long or multi-line prompts, pipe them: `printf '%s' "$prompt" | vilu tab send $n`.
3. `vilu tab wait $n`, then read the result with `vilu tab capture $n` (`-a` for more than one screen).

## What the answers mean

- `tab send` refuses while the agent is working: wait first.
- `tab wait` exits 0 when the agent is done, and **2 when it waits for the user** (a permission or a question). On 2, do not answer for the user: tell them which tab needs them, and what `vilu tab capture` shows there.
- `tab wait` refuses a tab whose agent has never said what it is doing (no hooks and no status of its own): use `vilu tab capture` to look at it instead.
- `tab close` refuses while a program runs in the tab. Only use `-f` on tabs you opened yourself.

## Rules

- Open tabs only when the user asked for work in another agent, and close the ones you opened when their work is read, unless the user wants to look at them.
- Agents in the same folder share its files: give a parallel agent its own folder or git worktree (`git worktree add ../repo-topic -b topic`) when both will edit.
- The user sees every tab. Don't type into a tab the user is working in, and don't send anything to a tab waiting for the user.

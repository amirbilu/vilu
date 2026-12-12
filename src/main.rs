mod agent;
mod app;
mod buffer;
mod changes;
mod diff;
mod file;
mod git;
mod highlight;
mod keys;
mod prompt;
mod sessions;
mod shell;
mod state;
mod theme;
mod tree;
mod ui;
mod watch;
mod window;

use std::{
    io,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use crossterm::{
    cursor::{SetCursorStyle, Show},
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use futures_util::StreamExt;
use ratatui::{DefaultTerminal, Terminal, backend::CrosstermBackend};
use tokio::time::{MissedTickBehavior, interval};

use agent::Agent;
use app::{App, Mode};
use diff::Diff;
use shell::Shell;
use tree::Tree;
use watch::{Change, Watch};

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    if std::env::args()
        .nth(1)
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("vilu {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let result = run(&mut terminal).await;
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        SetCursorStyle::DefaultUserShape
    );
    ratatui::restore();
    result
}

async fn run(terminal: &mut DefaultTerminal) -> io::Result<()> {
    // What runs in the main window: the arguments, or the default agent.
    let mut command: Vec<String> = std::env::args().skip(1).collect();
    if command.is_empty() {
        command.push(Agent::DEFAULT.program().into());
    }
    // The tabs are saved for the directory the program was started in.
    let state_file = std::env::current_dir()
        .ok()
        .and_then(|dir| state::file(&dir));
    let mut saved = state_file.as_deref().and_then(state::load);
    let (mut app, mut term_events) = App::new(terminal.size()?.into(), &command, saved.clone())?;
    let mut events = EventStream::new();
    // The tree follows the current session when its directory changes, but
    // is otherwise free to show a different one.
    let mut shell_cwd = app.shell().and_then(Shell::cwd);

    // The files are watched where they can be, and the tree and git are
    // read again when they change. `watched` is the directory last tried.
    let (fs_changes, mut fs_news) = tokio::sync::mpsc::unbounded_channel();
    let mut watch: Option<Watch> = None;
    let mut watched: Option<PathBuf> = None;
    // What may be out of date, to read again on the next tick; `soon` once
    // that tick has been brought forward, and `rewatch` when there are new
    // directories to watch.
    let (mut tree_stale, mut git_stale) = (false, false);
    let (mut soon, mut rewatch) = (false, false);
    let mut tick = interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shown_mode = None;
    // Git is asked off to the side, as it can be slow in a large repository:
    // when something may have changed, and every so often regardless.
    let (git_results, mut git_news) = tokio::sync::mpsc::unbounded_channel();
    let (mut git_busy, mut git_age) = (false, 4);

    while !app.should_quit {
        if let Some((path, line)) = app.edit.take() {
            // The editor has the terminal to itself until it exits. vilu
            // stops reading keys meanwhile, and the sessions carry on unseen.
            drop(events);
            if let Err(err) = edit(terminal, &path, line) {
                app.message = err;
            }
            events = EventStream::new();
            shown_mode = None;
        }
        app.set_area(terminal.size()?.into());
        // The cursor's shape is the only sign of the mode: a block outside Terminal mode.
        if shown_mode != Some(app.mode()) {
            shown_mode = Some(app.mode());
            let style = match app.mode() {
                Mode::Normal => SetCursorStyle::SteadyBlock,
                Mode::Terminal => SetCursorStyle::DefaultUserShape,
            };
            let _ = execute!(io::stdout(), style);
        }
        terminal.draw(|frame| ui::draw(frame, &app))?;

        tokio::select! {
            event = events.next() => match event {
                Some(Ok(Event::Key(key))) if key.kind == KeyEventKind::Press => {
                    let bytes = app.on_key(key);
                    if let Some(shell) = app.input_shell() {
                        shell.write(bytes);
                    }
                }
                Some(Ok(Event::Paste(text))) => {
                    if let Some(prompt) = &mut app.prompt {
                        prompt.insert(text.lines().next().unwrap_or_default().trim());
                    } else if let Some(shell) = app.input_shell() {
                        shell.paste(&text);
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err),
                None => break,
            },
            // A `j` no `k` came after goes to the agent after all.
            _ = tokio::time::sleep_until(app.j_due().unwrap_or_else(std::time::Instant::now).into()),
                if app.j_due().is_some() => {
                let bytes = app.send_j();
                if let Some(shell) = app.input_shell() {
                    shell.write(bytes);
                }
            }
            _ = tick.tick() => {
                soon = false;
                if std::mem::take(&mut rewatch) {
                    watch = watched.as_deref().and_then(|root| Watch::new(root, fs_changes.clone()));
                }
                let cwd = app.shell().and_then(Shell::cwd);
                git_age += 1;
                // With a watch this is only in case something was missed.
                if git_age >= if watch.is_some() { 40 } else { 4 } {
                    (tree_stale, git_stale) = (true, true);
                }
                // Kept until git can be asked, in case it is busy now.
                git_stale |= cwd != shell_cwd || app.diff_is_plain();
                if !git_busy && git_stale {
                    (git_busy, git_age, git_stale) = (true, 0, false);
                    let (dir, results) = (cwd.clone(), git_results.clone());
                    // A diff on screen is read again too, to follow the file.
                    let shown = app.diff_shown();
                    std::thread::spawn(move || {
                        let git = dir.as_deref().and_then(git::probe);
                        // Only lines that differ from those shown are worth
                        // working out the colors of.
                        let diff = shown.and_then(|(root, file, against, stamp)| {
                            let lines = git::diff(&root, &file, against.as_deref());
                            let changed = diff::stamp(&lines) != stamp;
                            changed.then(|| Diff::highlighted(file, lines))
                        });
                        let _ = results.send((dir, git, diff));
                    });
                }
                if let Some(dir) = &cwd
                    && cwd != shell_cwd
                {
                    if *dir != app.tree.root {
                        app.tree = Tree::new(dir.clone());
                    }
                    shell_cwd = cwd;
                } else if tree_stale {
                    app.tree.rescan();
                }
                tree_stale = false;
                app.refresh_file();
                persist(&mut app, state_file.as_deref(), &mut saved);
            }
            Some((dir, git, diff)) = git_news.recv() => {
                git_busy = false;
                // The whole repository is watched, or outside one, the
                // directory the session is in.
                let root = git.as_ref().map(|git| git.root.clone()).or(dir);
                if root != watched {
                    watch = root.as_deref().and_then(|root| Watch::new(root, fs_changes.clone()));
                    watched = root;
                }
                app.changes.git = git;
                if let Some(diff) = diff {
                    app.set_diff(diff);
                }
            }
            Some(change) = fs_news.recv() => {
                (tree_stale, git_stale) = (true, true);
                rewatch |= change == Change::Directories;
                // Changes come in bursts; the tick that reads them follows
                // the first by a moment.
                if !std::mem::replace(&mut soon, true) {
                    tick.reset_after(Duration::from_millis(50));
                }
            }
            event = term_events.recv() => {
                // Where the files are not watched, output from a session is
                // the hint that they may have changed.
                let tree_watched = watch.as_ref().is_some_and(|watch| watch.covers(&app.tree.root));
                tree_stale |= !tree_watched;
                git_stale |= watch.is_none();
                // Handle everything queued before redrawing once.
                let mut event = event;
                while let Some((id, term_event)) = event {
                    app.on_term_event(id, term_event);
                    event = term_events.try_recv().ok();
                }
            }
        }
    }
    persist(&mut app, state_file.as_deref(), &mut saved);
    Ok(())
}

/// Hand the terminal to the user's editor, open at `line` of `path`, and take
/// it back when the editor exits. `+line` is how vi, vim, nvim, nano, emacs
/// and helix are told the line.
fn edit(terminal: &mut DefaultTerminal, path: &Path, line: usize) -> Result<(), String> {
    // $VISUAL or $EDITOR, or else the first of the usual ones there is.
    let chosen = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|editor| !editor.trim().is_empty());
    let editors = match &chosen {
        Some(editor) => vec![editor.as_str()],
        None => vec!["nvim", "vim", "vi", "nano"],
    };
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        SetCursorStyle::DefaultUserShape,
        LeaveAlternateScreen,
        Show
    );
    let _ = disable_raw_mode();
    let mut result = Err("No editor found: set $EDITOR".to_string());
    for editor in editors {
        let mut words = editor.split_whitespace();
        let program = words.next().unwrap_or_default();
        let status = Command::new(program)
            .args(words)
            .arg(format!("+{line}"))
            .arg(path)
            .status();
        result = match status {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("{program} ended with {status}")),
            Err(err) if err.kind() == io::ErrorKind::NotFound && chosen.is_none() => continue,
            Err(err) => Err(format!("Cannot run {program}: {err}")),
        };
        break;
    }
    let _ = enable_raw_mode();
    let _ = execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste);
    // A new terminal knows nothing of what was on screen, so it draws all of
    // it. `clear` would ask the terminal where its cursor is, and give up
    // without redrawing when the answer does not come.
    if let Ok(fresh) = Terminal::new(CrosstermBackend::new(io::stdout())) {
        *terminal = fresh;
    }
    result
}

/// Save the open tabs if they differ from what is `saved`.
fn persist(app: &mut App, file: Option<&Path>, saved: &mut Option<state::State>) {
    let state = app.state();
    if let (Some(file), Some(state)) = (file, &state)
        // The last session ending is how the program is usually left, so the
        // tabs it leaves with no session are not what to come back to.
        && !state.sessions.is_empty()
        && saved.as_ref() != Some(state)
    {
        state::save(file, state);
        *saved = Some(state.clone());
    }
}

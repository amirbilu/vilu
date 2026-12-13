mod agent;
mod app;
mod buffer;
mod changes;
mod config;
mod diff;
mod file;
mod git;
mod highlight;
mod keys;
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
    time::Duration,
};

use crossterm::{
    cursor::SetCursorStyle,
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind},
    execute,
    style::Print,
};
use futures_util::StreamExt;
use ratatui::DefaultTerminal;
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
    // The config is read now, and again whenever it is written.
    let mut config_written = config::modified();
    app.set_config(config::load());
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
    // The agents are asked what they are doing off to the side as well.
    let (agent_results, mut agent_news) = tokio::sync::mpsc::unbounded_channel();
    let mut agents_asked = false;

    while !app.should_quit {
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
                    if let Some(shell) = app.input_shell() {
                        shell.paste(&text);
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(err)) => return Err(err),
                None => break,
            },
            _ = tick.tick() => {
                soon = false;
                if std::mem::take(&mut rewatch) {
                    watch = watched.as_deref().and_then(|root| Watch::new(root, fs_changes.clone()));
                }
                if !agents_asked && let Some((agent, program, pids)) = app.agents() {
                    agents_asked = true;
                    let results = agent_results.clone();
                    std::thread::spawn(move || {
                        let _ = results.send(agent.notes(&program, &pids));
                    });
                }
                let cwd = app.shell().and_then(Shell::cwd);
                git_age += 1;
                // With a watch this is only in case something was missed.
                if git_age >= if watch.is_some() { 40 } else { 4 } {
                    (tree_stale, git_stale) = (true, true);
                }
                // Kept until git can be asked, in case it is busy now.
                git_stale |= cwd != shell_cwd || app.diff_is_plain();
                git_stale |= std::mem::take(&mut app.against_changed);
                if !git_busy && git_stale {
                    (git_busy, git_age, git_stale) = (true, 0, false);
                    let (dir, results) = (cwd.clone(), git_results.clone());
                    // A diff on screen is read again too, to follow the file.
                    let shown = app.diff_shown();
                    let against = app.against.clone();
                    std::thread::spawn(move || {
                        let git = dir.as_deref().and_then(|dir| git::probe(dir, against.as_deref()));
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
                let written = config::modified();
                if written != config_written {
                    config_written = written;
                    app.set_config(config::load());
                }
                // An agent that stopped in a tab out of sight rings the bell.
                if std::mem::take(&mut app.bell) {
                    execute!(io::stdout(), Print('\x07'))?;
                }
            }
            Some(notes) = agent_news.recv() => {
                (agents_asked, app.notes) = (false, notes);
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
                // A diff on screen was read against the commit compared with
                // before; if that is another now, it is read again.
                let against = |git: &Option<git::Git>| git.as_ref().map(|git| git.against.clone());
                git_stale |= against(&git) != against(&app.changes.git);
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

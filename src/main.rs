mod app;
mod buffer;
mod changes;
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
mod window;

use std::{io, path::Path, time::Duration};

use crossterm::{
    cursor::SetCursorStyle,
    event::{DisableBracketedPaste, EnableBracketedPaste, Event, EventStream, KeyEventKind},
    execute,
};
use futures_util::StreamExt;
use ratatui::{DefaultTerminal, layout::Rect};
use tokio::time::{MissedTickBehavior, interval};

use app::{App, Mode};
use diff::Diff;
use shell::Shell;
use tree::Tree;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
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
    // What runs in the main window: the arguments, or Claude Code by default.
    let mut command: Vec<String> = std::env::args().skip(1).collect();
    if command.is_empty() {
        command.push("claude".into());
    }
    // The tabs are saved for the directory the program was started in.
    let state_file = std::env::current_dir()
        .ok()
        .and_then(|dir| state::file(&dir));
    let mut saved = state_file.as_deref().and_then(state::load);
    let (mut app, mut term_events) = App::new(screen(terminal)?, &command, saved.clone())?;
    let mut events = EventStream::new();
    // The tree follows the current session when its directory changes, but
    // is otherwise free to show a different one.
    let mut shell_cwd = app.shell().and_then(Shell::cwd);

    // Shell output may mean files changed; the tree is rescanned on the next tick.
    let mut tree_stale = false;
    let mut tick = interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut shown_mode = None;
    // Git is asked off to the side, as it can be slow in a large repository:
    // when something may have changed, and every few ticks regardless.
    let (git_results, mut git_news) = tokio::sync::mpsc::unbounded_channel();
    let (mut git_busy, mut git_age) = (false, usize::MAX);

    while !app.should_quit {
        app.set_area(screen(terminal)?);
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
                let cwd = app.shell().and_then(Shell::cwd);
                git_age = git_age.saturating_add(1);
                let wanted = tree_stale || cwd != shell_cwd || git_age >= 4 || app.diff_is_plain();
                if !git_busy && wanted {
                    (git_busy, git_age) = (true, 0);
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
                        let _ = results.send((git, diff));
                    });
                }
                if let Some(tree) = app.tree_mut() {
                    if cwd.is_some() && cwd != shell_cwd {
                        if cwd.as_ref() != Some(&tree.root) {
                            *tree = Tree::new(cwd.clone().unwrap_or_default());
                        }
                        shell_cwd = cwd;
                    } else if tree_stale {
                        tree.rescan();
                    }
                    tree_stale = false;
                }
                app.refresh_file();
                app.expire_prefix(std::time::Instant::now());
                persist(&mut app, state_file.as_deref(), &mut saved);
            }
            Some((git, diff)) = git_news.recv() => {
                git_busy = false;
                app.set_status(git);
                if let Some(diff) = diff {
                    app.set_diff(diff);
                }
            }
            event = term_events.recv() => {
                tree_stale = true;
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

fn screen(terminal: &DefaultTerminal) -> io::Result<Rect> {
    let size = terminal.size()?;
    Ok(Rect::new(0, 0, size.width, size.height))
}

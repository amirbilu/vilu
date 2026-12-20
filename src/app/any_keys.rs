//! Whatever a person, a terminal or an agent's hooks can send, in any
//! order, and a frame drawn after each: none of it may panic. The server
//! catches a panic and goes on, so one that got through would be met by
//! someone who may never report it.
//!
//! It stays in a folder of its own. `:worktree` is the one command that
//! writes outside a tab, and is never entered.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use ratatui::{Terminal, backend::TestBackend};
use tokio::sync::mpsc::{self, UnboundedReceiver};

use super::*;
use crate::chance::Chance;

/// Screens a terminal can have, the smallest too.
const SIZES: [(u16, u16); 9] = [
    (100, 24),
    (80, 24),
    (59, 24),
    (200, 60),
    (30, 8),
    (10, 3),
    (2, 2),
    (1, 1),
    (0, 0),
];

/// The keys that are bound, and letters enough to type a command.
const CHARS: &str = "hjklwbe0^$gGHMLzt{}[]cTiaIAVyYp:/?*#nN-.'<>,! 123456789\
                     dfmoqrsuvxCRQ";

/// Commands whole, as random keys seldom spell one.
const COMMANDS: [&str; 24] = [
    "changes",
    "changes HEAD",
    "changes main...",
    "changes nope",
    "changes pr",
    "files",
    "agents",
    "help",
    "tabnew",
    "tabnew b",
    "tabnew Claude",
    "tabnew Nobody b",
    "tabn",
    "tabp",
    "tabc",
    "q",
    "q!",
    "qa!",
    "detach",
    "3",
    "99999999999999999999",
    "'<,'>look at this",
    "Review",
    "nonsense here",
];

/// A folder with a repository in it: a file changed since its commit, a
/// new one, a long one, and one that is not text.
fn sandbox(name: &str) -> (PathBuf, PathBuf) {
    let top = std::env::temp_dir().join(format!("vilu-any-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    let repo = top.join("repo");
    std::fs::create_dir_all(repo.join("b/d")).unwrap();
    let long: Vec<String> = (0..400).map(|n| format!("line {n}\tof many")).collect();
    std::fs::write(repo.join("a.txt"), "hello\n\tworld\n").unwrap();
    std::fs::write(repo.join("long.rs"), long.join("\n")).unwrap();
    std::fs::write(repo.join("b/c.txt"), "").unwrap();
    std::fs::write(repo.join("b/d/deep.txt"), "deep\n").unwrap();
    std::fs::write(repo.join("b/wide.txt"), "é漢字🙂 ".repeat(200)).unwrap();
    std::fs::write(repo.join("bytes.bin"), [0xff, 0x00, 0xfe, b'\n', 0x80]).unwrap();
    let git = |args: &[&str]| {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend_from_slice(args);
        Command::new("git")
            .args(all)
            .current_dir(&repo)
            .output()
            .unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
    std::fs::write(repo.join("a.txt"), "hello\nthere\n\tworld\nand more\n").unwrap();
    std::fs::write(repo.join("long.rs"), long[..350].join("\n") + "\nthe end\n").unwrap();
    std::fs::write(repo.join("new.txt"), "new\n").unwrap();
    std::fs::remove_file(repo.join("b/c.txt")).unwrap();
    let top = top.canonicalize().unwrap();
    (top.clone(), top.join("repo"))
}

/// An app, and what it would tell its server.
struct Run {
    app: App,
    terms: UnboundedReceiver<(usize, TermEvent)>,
    news: UnboundedReceiver<News>,
    screens: [Terminal<TestBackend>; 2],
}

fn screen(cols: u16, rows: u16) -> Terminal<TestBackend> {
    Terminal::new(TestBackend::new(cols, rows)).unwrap()
}

impl Run {
    fn new(repo: &Path) -> Run {
        let (said, terms) = mpsc::unbounded_channel();
        let (told, news) = mpsc::unbounded_channel();
        let mut app = App::new(("cat".into(), Vec::new()), said, told);
        app.without_hooks = |_| Vec::new();
        let mut config = Config::default();
        config.prompts.insert("Review".into(), "review it".into());
        app.set_config(Ok(config));
        app.attach(
            0,
            Size {
                cols: 100,
                rows: 24,
            },
        );
        app.attach(1, Size { cols: 80, rows: 24 });
        app.tab_new("", repo).unwrap();
        Run {
            app,
            terms,
            news,
            screens: [screen(100, 24), screen(80, 24)],
        }
    }

    /// What the server's loop does between events, and a frame for each
    /// client.
    fn settle(&mut self) {
        while let Ok((id, event)) = self.terms.try_recv() {
            self.app.on_term_event(id, event);
        }
        while let Ok(news) = self.news.try_recv() {
            self.app.on_news(news);
        }
        for (client, screen) in self.screens.iter_mut().enumerate() {
            screen
                .draw(|frame| crate::ui::draw(frame, &self.app, client))
                .unwrap();
        }
    }
}

fn key(chance: &mut Chance) -> KeyEvent {
    let ctrl = KeyModifiers::CONTROL;
    let none = KeyModifiers::NONE;
    let plain = |code| KeyEvent::new(code, none);
    match chance.below(24) {
        0..=11 => {
            let chars: Vec<char> = CHARS.chars().collect();
            let c = *chance.pick(&chars);
            // A terminal says Shift with a capital, or does not.
            let shift = c.is_ascii_uppercase() && chance.one_in(2);
            KeyEvent::new(
                KeyCode::Char(c),
                if shift { KeyModifiers::SHIFT } else { none },
            )
        }
        12 | 13 => KeyEvent::new(KeyCode::Char('w'), ctrl),
        14 => {
            let c = *chance.pick(&['d', 'u', 'f', 'b', 'o', 'l', 'n', 'r', 'h', 'c', '\\', '4']);
            KeyEvent::new(KeyCode::Char(c), ctrl)
        }
        15 | 16 => plain(KeyCode::Enter),
        17 | 18 => plain(KeyCode::Esc),
        19 => plain(*chance.pick(&[KeyCode::Tab, KeyCode::BackTab])),
        20 | 21 => plain(*chance.pick(&[
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Backspace,
            KeyCode::Delete,
        ])),
        22 => plain(KeyCode::Char(':')),
        _ => *chance.pick(&[
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT),
            plain(KeyCode::F(5)),
            plain(KeyCode::Null),
            plain(KeyCode::Char('é')),
            plain(KeyCode::Char('漢')),
        ]),
    }
}

/// Whether Enter may be pressed on what client `client` has typed after
/// `:`. Not on `:worktree`, which makes a folder beside the repository; not
/// on a folder named from outside the tab's own; not on one more tab than
/// there is use for.
fn may_enter(app: &App, client: usize) -> bool {
    let Some(command) = app.view(client).and_then(|view| view.command.as_deref()) else {
        return true;
    };
    if !command.starts_with(':') {
        return true;
    }
    let outside = command
        .split_whitespace()
        .any(|word| word.starts_with('/') || word.starts_with('~') || word.contains(".."));
    !(command.contains("wor") || outside || (command.contains("tabnew") && app.tabs.len() >= 5))
}

/// Press `key` for `client`, unless it would leave the sandbox. What the
/// server would do about it is done here.
fn press(run: &mut Run, client: usize, key: KeyEvent, top: &Path, repo: &Path) {
    let Some(view) = run.app.view(client) else {
        run.app.attach(client, Size { cols: 80, rows: 24 });
        return;
    };
    // `-` goes up a folder: never above where it began.
    let here = std::env::current_dir().unwrap();
    if key.code == KeyCode::Char('-') && (view.tree.root == top || view.tree.root == here) {
        return;
    }
    if key.code == KeyCode::Enter && !may_enter(&run.app, client) {
        run.app
            .on_event(client, &Event::Key(KeyEvent::from(KeyCode::Esc)));
        return;
    }
    match run.app.on_event(client, &Event::Key(key)) {
        Action::Detach => {
            run.app.detach(client);
            run.app.attach(client, Size { cols: 80, rows: 24 });
            run.screens[client] = screen(80, 24);
        }
        // The server would end here: another begins.
        Action::Stop | Action::Restart(_) => *run = Run::new(repo),
        Action::Nothing | Action::Redraw | Action::Refresh => {}
    }
}

/// The last things done, said if the test fails: the seed alone gives them
/// again, but for when the agents' own output arrived.
struct Trail(u64, Vec<String>);

impl Trail {
    /// With `VILU_TRAIL` set, said as it is done: what hangs says nothing
    /// afterwards.
    fn did(&mut self, what: String) {
        if std::env::var_os("VILU_TRAIL").is_some() {
            eprintln!("{} {what}", self.1.len());
        }
        self.1.push(what);
    }
}

impl Drop for Trail {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let from = self.1.len().saturating_sub(60);
            eprintln!(
                "seed {}, after {} steps, the last of them:\n{}",
                self.0,
                self.1.len(),
                self.1[from..].join("\n")
            );
        }
    }
}

/// What the keys got to, so that a change that keeps them from somewhere
/// is seen: a test that no longer reaches a diff finds no bug in one.
#[derive(Debug, Default, PartialEq)]
struct Reached {
    file: bool,
    diff: bool,
    agents: bool,
    changes: bool,
    lines_picked: bool,
    completion: bool,
    typing: bool,
    start_screen: bool,
}

impl Reached {
    fn see(&mut self, view: &View) {
        self.file |= matches!(view.shown, Some(Shown::File(_)));
        self.diff |= matches!(view.shown, Some(Shown::Diff(..)));
        self.agents |= matches!(view.shown, Some(Shown::Agents(_)));
        self.changes |= view.side == Side::Changes;
        self.lines_picked |= view.visual.is_some();
        self.completion |= view.completion.is_some();
        self.typing |= view.typing();
        self.start_screen |= view.tab.is_none();
    }
}

fn try_seed(seed: u64, steps: usize, top: &Path, repo: &Path, reached: &mut Reached) {
    let mut chance = Chance::new(seed);
    let mut run = Run::new(repo);
    let mut trail = Trail(seed, Vec::new());
    let states = [State::Working, State::Waiting, State::Done];
    for _ in 0..steps {
        let client = chance.below(2);
        // A tab's id, or one no tab has.
        let id = match chance.one_in(4) {
            true => 9999,
            false => chance.below(run.app.next_id + 1),
        };
        // A tab as `vilu tab` names it: a number, a folder, or neither.
        let name = chance
            .pick(&["1", "2", "0", "7", "repo", "b", "", "none", "-1"])
            .to_string();
        match chance.below(60) {
            0 | 1 => {
                let (cols, rows) = *chance.pick(&SIZES);
                trail.did(format!("{client}: resize {cols}x{rows}"));
                run.app.resize(client, Size { cols, rows });
                run.screens[client] = screen(cols, rows);
            }
            2 => {
                let text =
                    *chance.pick(&["pasted", "two\nlines\r\n", "", "é漢🙂\t\x1b[31m", ":q!\n"]);
                trail.did(format!("{client}: paste {text:?}"));
                run.app.on_event(client, &Event::Paste(text.into()));
            }
            3 => {
                let event = chance.pick(&[Event::FocusLost, Event::FocusGained]).clone();
                trail.did(format!("{client}: {event:?}"));
                run.app.on_event(client, &event);
            }
            4 => {
                trail.did(format!("{client}: detach, attach"));
                run.app.detach(client);
                let (cols, rows) = *chance.pick(&SIZES);
                run.app.attach(client, Size { cols, rows });
                run.screens[client] = screen(cols, rows);
            }
            5 | 6 => {
                trail.did("tick".into());
                run.app.tick();
            }
            7 | 8 => {
                let state = *chance.pick(&states);
                let said = chance
                    .pick(&[None, Some(""), Some("cargo test"), Some("é漢🙂\n\tlong ")])
                    .map(|said| said.repeat(chance.below(40) + 1));
                trail.did(format!("hook: tab {id} {state:?} {said:?}"));
                run.app.set_state(id, state, said);
            }
            9 => {
                let cwd = chance.pick(&[None, Some("b"), Some("b/d"), Some("gone")]);
                let editing = chance.pick(&[None, Some("a.txt"), Some("b/gone.txt"), Some("b")]);
                trail.did(format!("hook: tab {id} in {cwd:?} edits {editing:?}"));
                run.app.set_doing(
                    id,
                    cwd.map(|dir| repo.join(dir)),
                    editing.map(|file| repo.join(file)),
                );
            }
            10 => {
                let session = Session {
                    agent: chance.pick(&["Claude", "Codex", "Nobody", ""]).to_string(),
                    id: chance.pick(&["0a1b-2c", "", "é 漢\n"]).to_string(),
                };
                trail.did(format!("hook: tab {id} is {session:?}"));
                run.app.set_session(id, session);
            }
            11 => {
                trail.did(format!("vilu tab send, wait, capture {name:?}; ls"));
                let _ = run.app.send_to(&name, "said to it");
                let _ = run.app.tab_state(&name);
                let _ = run.app.tab_capture(&name, chance.one_in(2));
                let _ = (run.app.summary(), run.app.working(), run.app.saved());
            }
            12 => {
                let force = chance.one_in(2);
                trail.did(format!("vilu tab close {name:?} {force}"));
                let _ = run.app.tab_close(&name, force);
            }
            13 if run.app.tabs.len() < 5 => {
                let agent = *chance.pick(&["", "Claude", "Nobody"]);
                let dir = repo.join(chance.pick(&["", "b", "b/d", "gone"]));
                trail.did(format!("vilu tab new {agent:?} {dir:?}"));
                let _ = run.app.tab_new(agent, &dir);
            }
            14 => {
                trail.did("the agents get a word in".into());
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            // A diff takes more keys in a row than chance gives: the
            // changes, once git has said what they are, then one of them.
            15 => {
                trail.did(format!("{client}: opens a change"));
                for c in ":changes".chars() {
                    press(
                        &mut run,
                        client,
                        KeyEvent::from(KeyCode::Char(c)),
                        top,
                        repo,
                    );
                }
                press(&mut run, client, KeyEvent::from(KeyCode::Enter), top, repo);
                std::thread::sleep(std::time::Duration::from_millis(30));
                run.settle();
                let ctrl_w = KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL);
                press(&mut run, client, ctrl_w, top, repo);
                for c in "lgg".chars().chain("j".repeat(chance.below(5) + 1).chars()) {
                    press(
                        &mut run,
                        client,
                        KeyEvent::from(KeyCode::Char(c)),
                        top,
                        repo,
                    );
                }
                press(&mut run, client, KeyEvent::from(KeyCode::Enter), top, repo);
            }
            16..=19 => {
                let command = *chance.pick(&COMMANDS);
                trail.did(format!("{client}: :{command}"));
                for c in format!(":{command}").chars() {
                    press(
                        &mut run,
                        client,
                        KeyEvent::from(KeyCode::Char(c)),
                        top,
                        repo,
                    );
                }
                press(&mut run, client, KeyEvent::from(KeyCode::Enter), top, repo);
            }
            _ => {
                let key = key(&mut chance);
                trail.did(format!("{client}: {}", config::mark(&key)));
                press(&mut run, client, key, top, repo);
            }
        }
        run.settle();
        // Nothing has left the sandbox, but for a start screen's tab,
        // which opens where the tests run.
        let here = std::env::current_dir().unwrap();
        let inside = |path: &Path| path.starts_with(top) || path.starts_with(&here);
        for tab in &run.app.tabs {
            assert!(inside(&tab.cwd), "a tab is in {}", tab.cwd.display());
        }
        for view in run.app.views.values() {
            let root = &view.tree.root;
            assert!(inside(root), "a tree is of {}", root.display());
            reached.see(view);
        }
    }
}

#[test]
fn nothing_typed_sent_or_resized_in_any_order_is_a_bug() {
    let (top, repo) = sandbox("keys");
    let mut reached = Reached::default();
    for seed in 1..=6 {
        try_seed(seed, 1000, &top, &repo, &mut reached);
    }
    let all = Reached {
        file: true,
        diff: true,
        agents: true,
        changes: true,
        lines_picked: true,
        completion: true,
        typing: true,
        start_screen: true,
    };
    assert_eq!(reached, all);
    std::fs::remove_dir_all(&top).unwrap();
}

/// Many more, when looking for one: `cargo test -- --ignored any_keys`,
/// with `VILU_SEEDS=first,count` for others than the first thousand.
#[test]
#[ignore = "takes minutes"]
fn nor_in_many_more_orders() {
    let (top, repo) = sandbox("more");
    let wanted = std::env::var("VILU_SEEDS").unwrap_or_default();
    let (first, count) = wanted.split_once(',').unwrap_or(("100", "1000"));
    let (first, count): (u64, u64) = (first.parse().unwrap(), count.parse().unwrap());
    for seed in first..first + count {
        try_seed(seed, 3000, &top, &repo, &mut Reached::default());
    }
    std::fs::remove_dir_all(&top).unwrap();
}

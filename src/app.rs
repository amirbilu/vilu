//! What is open, and what each client is looking at.
//!
//! The app takes events and draws frames. It never touches a terminal of its
//! own, so it neither knows nor cares whether the frames go to a client of the
//! server or to the terminal it was started in.
//!
//! The tabs are shared: every client sees the same agents. What a client
//! looks at is its own: its tab, its mode, the command it is typing.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};

use alacritty_terminal::event::Event as TermEvent;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::session::{Events, Size, Terminal};

/// What the server does after an event.
#[derive(Debug, PartialEq)]
pub enum Action {
    Nothing,
    /// Draw every client again.
    Redraw,
    /// Let the client the event came from go.
    Detach,
    /// Stop the server.
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Keys are vilu2's.
    Normal,
    /// Keys go to the agent.
    Agent,
}

/// One agent, in a folder.
pub struct Tab {
    pub id: usize,
    /// Its folder's name. Not the title the agent sets: Claude Code's is the
    /// same in every tab.
    pub name: String,
    pub cwd: PathBuf,
    pub terminal: Terminal,
}

/// What one client sees and is typing.
pub struct View {
    /// The client's whole screen.
    pub size: Size,
    /// The id of the tab it shows.
    pub tab: Option<usize>,
    pub mode: Mode,
    /// A `:` command being typed.
    pub command: Option<String>,
    pub message: Option<String>,
    /// The first key of two: `w` after Ctrl-w, `g`.
    pending: Option<char>,
}

pub struct App {
    pub started: Instant,
    /// What agents reported, newest last.
    pub reports: Vec<String>,
    pub tabs: Vec<Tab>,
    /// By client id.
    views: HashMap<usize, View>,
    /// The tab a client last looked at, for the next client to attach.
    recent: Option<usize>,
    next_id: usize,
    events: Events,
    /// What a tab runs: the agent and its arguments.
    agent: (String, Vec<String>),
}

impl App {
    /// An app whose tabs run `agent`, and whose terminals tell `events` what
    /// they do.
    pub fn new(agent: (String, Vec<String>), events: Events) -> App {
        App {
            started: Instant::now(),
            reports: Vec::new(),
            tabs: Vec::new(),
            views: HashMap::new(),
            recent: None,
            next_id: 0,
            events,
            agent,
        }
    }

    pub fn view(&self, client: usize) -> Option<&View> {
        self.views.get(&client)
    }

    pub fn tab(&self, id: usize) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// A client attached at `size`. It shows the tab looked at last; with
    /// none open, it starts one where the server was started.
    pub fn attach(&mut self, client: usize, size: Size) {
        let tab = self.recent.or(self.tabs.first().map(|tab| tab.id));
        let mode = match tab {
            Some(_) => Mode::Agent,
            None => Mode::Normal,
        };
        let view = View {
            size,
            tab,
            mode,
            command: None,
            message: None,
            pending: None,
        };
        self.views.insert(client, view);
        match tab {
            Some(_) => self.fit(client),
            None => {
                let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
                self.open(client, cwd);
            }
        }
    }

    pub fn resize(&mut self, client: usize, size: Size) {
        if let Some(view) = self.views.get_mut(&client) {
            view.size = size;
            self.fit(client);
        }
    }

    pub fn detach(&mut self, client: usize) {
        self.views.remove(&client);
    }

    /// The tab a client shows takes that client's size: the last client to
    /// look at a tab or type to it decides.
    fn fit(&mut self, client: usize) {
        let Some(view) = self.views.get(&client) else {
            return;
        };
        let size = agent_size(view.size);
        if let Some(tab) = view
            .tab
            .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id))
        {
            tab.terminal.resize(size);
            self.recent = Some(tab.id);
        }
    }

    /// Start an agent in `cwd`, in a new tab the client then shows.
    fn open(&mut self, client: usize, cwd: PathBuf) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let id = self.next_id;
        self.next_id += 1;
        let spawned = Terminal::spawn(
            id,
            agent_size(view.size),
            self.agent.clone(),
            Some(cwd.clone()),
            self.events.clone(),
        );
        match spawned {
            Ok(terminal) => {
                let name = folder_name(&cwd);
                self.tabs.push(Tab {
                    id,
                    name,
                    cwd,
                    terminal,
                });
                view.tab = Some(id);
                view.mode = Mode::Agent;
                self.recent = Some(id);
            }
            Err(err) => view.message = Some(format!("could not start {}: {err}", self.agent.0)),
        }
    }

    /// Close tab `id`, and its agent with it. Clients showing it move to
    /// the tab now in its place.
    fn close(&mut self, id: usize) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        self.tabs.remove(index);
        let next = self
            .tabs
            .get(index.min(self.tabs.len().saturating_sub(1)))
            .map(|tab| tab.id);
        if self.recent == Some(id) {
            self.recent = next;
        }
        let moved: Vec<usize> = self
            .views
            .iter_mut()
            .filter(|(_, view)| view.tab == Some(id))
            .map(|(client, view)| {
                view.tab = next;
                view.pending = None;
                if next.is_none() {
                    view.mode = Mode::Normal;
                }
                *client
            })
            .collect();
        for client in moved {
            self.fit(client);
        }
    }

    pub fn on_event(&mut self, client: usize, event: &Event) -> Action {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(client, *key),
            Event::Paste(text) => self.on_paste(client, text),
            _ => Action::Nothing,
        }
    }

    fn on_paste(&mut self, client: usize, text: &str) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        if let Some(command) = &mut view.command {
            command.push_str(&text.replace(['\r', '\n'], " "));
            return Action::Redraw;
        }
        if view.mode == Mode::Agent
            && let Some(id) = view.tab
        {
            self.fit(client);
            if let Some(tab) = self.tab(id) {
                tab.terminal.paste(text);
            }
        }
        Action::Nothing
    }

    fn on_key(&mut self, client: usize, key: KeyEvent) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        if view.command.is_some() {
            return self.on_command_key(client, key);
        }
        let ctrl_w = key.code == KeyCode::Char('w') && key.modifiers == KeyModifiers::CONTROL;
        let char = match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => Some(c),
            _ => None,
        };
        match (view.pending.take(), view.mode) {
            (Some('w'), _) => match char {
                Some('d') => Action::Detach,
                Some('N') => {
                    view.mode = Mode::Normal;
                    Action::Redraw
                }
                // Pressed twice, it is for the agent after all.
                _ if ctrl_w && view.mode == Mode::Agent => self.send_key(client, key),
                _ => Action::Nothing,
            },
            (Some('g'), _) => match char {
                Some('t') => self.step(client, 1),
                Some('T') => self.step(client, -1),
                _ => Action::Nothing,
            },
            _ if ctrl_w => {
                view.pending = Some('w');
                Action::Nothing
            }
            (_, Mode::Agent) => self.send_key(client, key),
            (_, Mode::Normal) => {
                view.message = None;
                match char {
                    Some('i' | 'a') if view.tab.is_some() => view.mode = Mode::Agent,
                    Some(':') => view.command = Some(String::new()),
                    Some('g') => view.pending = Some('g'),
                    _ => {}
                }
                Action::Redraw
            }
        }
    }

    fn send_key(&mut self, client: usize, key: KeyEvent) -> Action {
        self.fit(client);
        let id = self.views.get(&client).and_then(|view| view.tab);
        if let Some(tab) = id.and_then(|id| self.tab(id)) {
            tab.terminal.key(key);
        }
        Action::Nothing
    }

    /// Show the tab `by` places along, going round at either end.
    fn step(&mut self, client: usize, by: isize) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let count = self.tabs.len() as isize;
        let Some(at) = view
            .tab
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id))
        else {
            return Action::Nothing;
        };
        let next = (at as isize + by).rem_euclid(count) as usize;
        view.tab = Some(self.tabs[next].id);
        self.fit(client);
        Action::Redraw
    }

    fn on_command_key(&mut self, client: usize, key: KeyEvent) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let Some(command) = &mut view.command else {
            return Action::Nothing;
        };
        match key.code {
            KeyCode::Char(c) => command.push(c),
            KeyCode::Backspace if command.is_empty() => view.command = None,
            KeyCode::Backspace => {
                command.pop();
            }
            KeyCode::Esc => view.command = None,
            KeyCode::Enter => {
                let line = view.command.take().unwrap_or_default();
                return self.run(client, &line);
            }
            _ => {}
        }
        Action::Redraw
    }

    /// Run a `:` command typed in `client`.
    fn run(&mut self, client: usize, line: &str) -> Action {
        let line = line.trim();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let shown = self.views.get(&client).and_then(|view| view.tab);
        let message = match word {
            "" => None,
            "q" | "quit" | "tabclose" => match shown {
                Some(id) => {
                    self.close(id);
                    None
                }
                None => Some("no tab to close".to_string()),
            },
            "tabnew" => {
                let here = shown
                    .and_then(|id| self.tab(id))
                    .map(|tab| tab.cwd.clone())
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_else(|| "/".into());
                let cwd = folder(&here, rest.trim());
                match cwd.is_dir() {
                    true => {
                        self.open(client, cwd);
                        None
                    }
                    false => Some(format!("no such folder: {}", cwd.display())),
                }
            }
            _ => Some(format!("not a command: {word}")),
        };
        if let Some(view) = self.views.get_mut(&client)
            && message.is_some()
        {
            view.message = message;
        }
        Action::Redraw
    }

    /// What terminal `id` said.
    pub fn on_term_event(&mut self, id: usize, event: TermEvent) -> Action {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Action::Nothing;
        };
        match event {
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                let name = tab.name.clone();
                for view in self.views.values_mut().filter(|v| v.tab == Some(id)) {
                    view.message = Some(format!("{name}: the agent exited"));
                }
                self.close(id);
                Action::Redraw
            }
            event => match tab.terminal.answer(event) {
                true => Action::Redraw,
                false => Action::Nothing,
            },
        }
    }

    pub fn report(&mut self, args: Vec<String>) {
        self.reports.push(args.join(" "));
        let excess = self.reports.len().saturating_sub(5);
        self.reports.drain(..excess);
    }

    /// One line for `vilu2 ls`.
    pub fn summary(&self) -> String {
        let pid = std::process::id();
        let up = self.started.elapsed().as_secs();
        format!(
            "vilu2 server {pid}, up {up}s, {} client(s) attached, {} agent(s)",
            self.views.len(),
            self.tabs.len()
        )
    }
}

/// The agent's share of a client's screen: all but the tab row and the
/// command row.
pub fn agent_size(size: Size) -> Size {
    Size {
        cols: size.cols.max(1),
        rows: size.rows.saturating_sub(2).max(1),
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The folder `typed` names, from `here`: `~` is home, and nothing is `here`.
fn folder(here: &Path, typed: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match (typed, home) {
        ("", _) => here.to_path_buf(),
        ("~", Some(home)) => home,
        (typed, Some(home)) if typed.starts_with("~/") => home.join(&typed[2..]),
        (typed, _) => here.join(typed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    const SIZE: Size = Size { cols: 80, rows: 24 };

    fn app() -> App {
        App::new(("cat".into(), Vec::new()), mpsc::unbounded_channel().0)
    }

    fn press(app: &mut App, client: usize, code: KeyCode, modifiers: KeyModifiers) -> Action {
        app.on_event(client, &Event::Key(KeyEvent::new(code, modifiers)))
    }

    fn type_keys(app: &mut App, client: usize, keys: &str) {
        for c in keys.chars() {
            press(app, client, KeyCode::Char(c), KeyModifiers::NONE);
        }
    }

    fn ctrl_w(app: &mut App, client: usize) {
        press(app, client, KeyCode::Char('w'), KeyModifiers::CONTROL);
    }

    fn command(app: &mut App, client: usize, line: &str) {
        type_keys(app, client, &format!(":{line}"));
        press(app, client, KeyCode::Enter, KeyModifiers::NONE);
    }

    fn shown(app: &App, client: usize) -> Option<usize> {
        app.view(client).unwrap().tab
    }

    #[test]
    fn the_first_client_starts_an_agent_and_types_to_it() {
        let mut app = app();
        app.attach(0, SIZE);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.view(0).unwrap().mode, Mode::Agent);
        assert_eq!(
            app.summary().split(", ").nth(2),
            Some("1 client(s) attached")
        );
    }

    #[test]
    fn ctrl_w_leads_to_normal_mode_or_detaching() {
        let mut app = app();
        app.attach(0, SIZE);
        ctrl_w(&mut app, 0);
        assert_eq!(
            press(&mut app, 0, KeyCode::Char('d'), KeyModifiers::NONE),
            Action::Detach
        );
        ctrl_w(&mut app, 0);
        type_keys(&mut app, 0, "N");
        assert_eq!(app.view(0).unwrap().mode, Mode::Normal);
        type_keys(&mut app, 0, "i");
        assert_eq!(app.view(0).unwrap().mode, Mode::Agent);
    }

    #[test]
    fn tabs_open_switch_and_close() {
        let mut app = app();
        app.attach(0, SIZE);
        ctrl_w(&mut app, 0);
        type_keys(&mut app, 0, "N");
        command(&mut app, 0, "tabnew /tmp");
        let [first, second] = [app.tabs[0].id, app.tabs[1].id];
        assert_eq!(shown(&app, 0), Some(second));
        assert_eq!(app.tabs[1].name, "tmp");
        assert_eq!(app.view(0).unwrap().mode, Mode::Agent);

        ctrl_w(&mut app, 0);
        type_keys(&mut app, 0, "Ngt");
        assert_eq!(shown(&app, 0), Some(first));
        type_keys(&mut app, 0, "gT");
        assert_eq!(shown(&app, 0), Some(second));

        command(&mut app, 0, "q");
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(shown(&app, 0), Some(first));
        command(&mut app, 0, "q");
        assert_eq!(shown(&app, 0), None);
        assert_eq!(app.view(0).unwrap().mode, Mode::Normal);
    }

    #[test]
    fn each_client_looks_at_its_own_tab() {
        let mut app = app();
        app.attach(0, SIZE);
        ctrl_w(&mut app, 0);
        type_keys(&mut app, 0, "N");
        command(&mut app, 0, "tabnew");
        let [first, second] = [app.tabs[0].id, app.tabs[1].id];
        // A new client shows the tab looked at last, then goes its own way.
        app.attach(1, Size { cols: 60, rows: 20 });
        assert_eq!(shown(&app, 1), Some(second));
        ctrl_w(&mut app, 1);
        type_keys(&mut app, 1, "Ngt");
        assert_eq!(shown(&app, 1), Some(first));
        assert_eq!(shown(&app, 0), Some(second));
        // What one client is typing is its own.
        type_keys(&mut app, 1, ":tab");
        assert_eq!(app.view(0).unwrap().command, None);
    }

    #[test]
    fn a_bad_command_or_folder_says_so() {
        let mut app = app();
        app.attach(0, SIZE);
        ctrl_w(&mut app, 0);
        type_keys(&mut app, 0, "N");
        command(&mut app, 0, "nope");
        assert_eq!(
            app.view(0).unwrap().message.as_deref(),
            Some("not a command: nope")
        );
        command(&mut app, 0, "tabnew /no/such/folder");
        assert_eq!(app.tabs.len(), 1);
        assert!(
            app.view(0)
                .unwrap()
                .message
                .as_deref()
                .unwrap()
                .starts_with("no such folder")
        );
    }

    #[test]
    fn a_tab_whose_agent_exits_closes() {
        let mut app = app();
        app.attach(0, SIZE);
        let id = app.tabs[0].id;
        // What an unknown terminal says is not taken for any tab's.
        assert_eq!(app.on_term_event(id + 7, TermEvent::Exit), Action::Nothing);
        assert_eq!(app.on_term_event(id, TermEvent::Exit), Action::Redraw);
        assert!(app.tabs.is_empty());
        let view = app.view(0).unwrap();
        assert_eq!(view.mode, Mode::Normal);
        assert!(
            view.message
                .as_deref()
                .unwrap()
                .ends_with("the agent exited")
        );
    }

    #[test]
    fn folders_are_found_from_the_tab_and_home() {
        let here = Path::new("/srv/project");
        assert_eq!(folder(here, ""), here);
        assert_eq!(folder(here, "sub"), here.join("sub"));
        assert_eq!(folder(here, "/tmp"), Path::new("/tmp"));
    }

    #[test]
    fn only_the_last_reports_are_kept() {
        let mut app = app();
        for n in 0..8 {
            app.report(vec![format!("{n}")]);
        }
        assert_eq!(app.reports, ["3", "4", "5", "6", "7"]);
    }
}

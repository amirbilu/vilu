//! What is open, and what each client is looking at.
//!
//! The app takes events and draws frames. It never touches a terminal of its
//! own, so it neither knows nor cares whether the frames go to a client of the
//! server or to the terminal it was started in.
//!
//! The tabs are shared: every client sees the same agents, and the changes
//! in each one's repository. What a client looks at is its own: its tab and
//! mode, the side column's files or changes, a file or diff it has opened,
//! where its cursors are, the command it is typing.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use alacritty_terminal::event::Event as TermEvent;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    agents::{self, Agents, Start},
    changes::Changes,
    complete::{self, Completion},
    config::{self, Act, Bind, Config},
    diff::{self, Diff},
    file::File,
    git::{self, Git},
    session::{Events, Size, Terminal},
    state::{Saved, Session},
    tree::Tree,
    vim::{Buffer, Motion, Window},
    watch::{self, Watch},
};

/// The windows a client has: the main one, where the agent is or a file or
/// diff in its place, and the side column.
pub const MAIN: usize = 0;
pub const SIDE: usize = 1;

/// The most rows of a diff that go to the agent as they are shown, with
/// what you say of them.
const QUOTED: usize = 20;

/// What `:help` shows.
const HELP: &str = include_str!("help.txt");

/// The width of the side column, and the narrowest screen that has one.
const SIDE_WIDTH: u16 = 31;
const MIN_WIDTH_FOR_SIDE: u16 = 60;

/// How many half-second ticks go by before git is asked again regardless:
/// often where files are not watched, rarely where a missed change is all
/// there is to catch.
const UNWATCHED_AGE: u32 = 4;
const WATCHED_AGE: u32 = 40;

/// What the server does after an event.
#[derive(Debug, PartialEq)]
pub enum Action {
    Nothing,
    /// Draw every client again.
    Redraw,
    /// Let the client the event came from go.
    Detach,
    /// Draw the client the event came from whole, from a clear screen, as
    /// vim's Ctrl-l does.
    Refresh,
    /// Stop the server.
    Stop,
    /// Stop the server, and start this binary in its place.
    Restart(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// Keys are vilu's.
    Normal,
    /// Keys go to the program in the tab, as in vim's terminal.
    Terminal,
}

/// Which of its two lists the side column shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Side {
    Files,
    Changes,
}

/// What the main window shows in the agent's place.
pub enum Shown {
    File(File),
    /// `:agents`: every tab and what its agent is doing.
    Agents(Agents),
    /// A diff, and the repository it is a diff in.
    Diff(Diff, PathBuf),
}

/// Word of work done off the server's own thread.
pub enum News {
    /// What git says of a tab's repository, and the diffs read again for
    /// the clients showing them.
    Git {
        tab: usize,
        git: Option<Git>,
        diffs: Vec<(usize, Diff)>,
    },
    /// Files changed under a tab's folder.
    Files { tab: usize, change: watch::Change },
    /// A worktree made for a client, and what to run in the tab opened there.
    Worktree {
        client: usize,
        dir: Result<PathBuf, String>,
        command: Option<Start>,
    },
}

/// One agent, in a folder, and what has changed in that folder's repository.
pub struct Tab {
    pub id: usize,
    /// Its folder's name. Not the title the program sets: an agent's is often the
    /// same in every tab.
    pub name: String,
    pub cwd: PathBuf,
    pub terminal: Terminal,
    pub changes: Changes,
    /// Word of files changing, and the folder it is for.
    watch: Option<Watch>,
    watched: Option<PathBuf>,
    /// Git is being asked, off to the side; and something may have changed
    /// since it was last asked, and how many ticks ago that was.
    asking: bool,
    stale: bool,
    age: u32,
    /// Its program rang the bell while out of sight: no client showed it,
    /// or a file or diff covered it. Its tab stands out until it is seen.
    pub rang: bool,
    /// Its program printed since its folder was last looked at: a shell
    /// that moved prints its prompt again.
    printed: bool,
    /// The commit `:changes` was told to compare with, instead of where the
    /// branch left master.
    against: Option<String>,
    /// What its agent last said it was doing, with `vilu set-state`: working,
    /// or waiting for you. Done is nothing.
    pub state: Option<State>,
    /// When that last changed, and the first line of what the agent said
    /// with it, such as why it waits.
    pub since: Option<Instant>,
    pub said: Option<String>,
    /// The session of the agent its hooks last spoke for, to resume after
    /// a restart while that agent still runs.
    pub session: Option<Session>,
    /// Its session was typed to resume, and its agent is yet to start.
    resuming: bool,
    /// The folder its agent says it works in, which the tab follows while
    /// the agent runs: a worktree, say, where the shell is not.
    agent_cwd: Option<PathBuf>,
    /// Its agent's hooks have spoken: what it says it is doing can be
    /// waited on.
    hooked: bool,
    /// A program was seen in front of its shell, as an agent is.
    ran: bool,
    /// That program has left since, and no agent's hooks have spoken after:
    /// what is typed there now goes to the shell, and is no agent's work.
    gone: bool,
    /// It left in the middle of its work, or never came to take the prompt
    /// kept for it: `vilu tab wait` says so, where it would wait for ever.
    died: bool,
    /// The agent started in it, by the name `:tabnew` takes, while it runs.
    pub agent: Option<String>,
    /// The tab whose agent opened this one, with `vilu tab new`.
    pub parent: Option<usize>,
    /// A first prompt, kept until its agent can take it, and since when.
    pending: Option<(String, Instant)>,
    /// Its program printed since the last tick.
    fresh: bool,
    /// When its first prompt was given to an agent that had said nothing
    /// of what it does yet.
    given: Option<Instant>,
}

/// An agent just given its first prompt is at work until it says so, for
/// this long: one that waits for it is not told that it says nothing
/// between the prompt and its first word.
const SPEAKS_WITHIN: Duration = Duration::from_secs(10);

/// An agent that has not come to take its first prompt by now did not
/// start: the prompt is dropped, and not typed to whatever is there.
const STARTS_WITHIN: Duration = Duration::from_secs(60);

/// What `vilu tab send` is told of a tab that waits for the person, and the
/// client ends with 2 on reading, as `vilu tab wait` does.
pub const WAITS: &str = "waits for the user";

/// The tabs one agent's tab may have open at once that it opened itself.
const CHILDREN: usize = 8;

/// What an agent says it is doing, with `vilu set-state` from its hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Working,
    /// For you: a question, or a permission to give.
    Waiting,
    /// Finished what it was asked.
    Done,
}

impl std::str::FromStr for State {
    type Err = String;

    fn from_str(text: &str) -> Result<State, String> {
        match text {
            "working" => Ok(State::Working),
            "waiting" => Ok(State::Waiting),
            "done" => Ok(State::Done),
            _ => Err(format!("{text}: say working, waiting or done")),
        }
    }
}

/// What one client sees and is typing.
pub struct View {
    /// The client's whole screen.
    pub size: Size,
    /// The id of the tab it shows.
    pub tab: Option<usize>,
    pub mode: Mode,
    /// A `:` command or a `/` search being typed, with the `:` or `/`.
    pub command: Option<String>,
    /// The names Tab goes through in the command, shown in a popup.
    pub completion: Option<Completion>,
    pub message: Option<String>,
    /// The client's terminal has the focus, or does not say: only then is
    /// what it shows seen.
    pub focused: bool,
    /// The first key of two: `w` after Ctrl-w, `g`, `]`, `[`.
    pub pending: Vec<KeyEvent>,
    /// A number typed before a key in Normal mode, 0 for none.
    pub count: usize,
    pub side: Side,
    /// The side column is shown, as it is at first; Ctrl-w c closes it.
    pub side_open: bool,
    /// The files of the tab's folder.
    pub tree: Tree,
    /// The main window and the side column.
    pub windows: [Window; 2],
    /// The window the keys move in.
    pub focus: usize,
    /// A file or diff in the main window, in the agent's place.
    pub shown: Option<Shown>,
    /// The row a selection of lines in the main window began on, while
    /// lines are being picked with `V`.
    pub visual: Option<usize>,
    /// Where the last diff put away was left: its repository, file, row and
    /// top. It opens there again.
    left: Option<(PathBuf, String, usize, usize)>,
}

impl View {
    /// What window `at` shows. The main window has no buffer while the
    /// program in the tab is live in it: typed to, or seen from the side.
    /// In Normal mode it is read as one, as in vim's Terminal-Normal mode.
    /// Take the file or diff out of the main window, keeping a diff's
    /// place. Whether there was one.
    fn put_away(&mut self) -> bool {
        let window = self.windows[MAIN];
        match self.shown.take() {
            Some(Shown::Diff(diff, root)) => {
                self.left = Some((root, diff.file.path, window.row, window.top));
                true
            }
            shown => shown.is_some(),
        }
    }

    pub fn buffer<'a>(&'a self, tab: Option<&'a Tab>, at: usize) -> Option<Buffer<'a>> {
        Some(match (at, &self.shown, self.side) {
            (MAIN, Some(Shown::File(file)), _) => Buffer::File(file),
            (MAIN, Some(Shown::Diff(diff, _)), _) => Buffer::Diff(diff),
            (MAIN, Some(Shown::Agents(agents)), _) => Buffer::Agents(agents),
            (MAIN, None, _) if self.mode == Mode::Normal && self.focus == MAIN => {
                Buffer::Terminal(&tab?.terminal)
            }
            (MAIN, None, _) => return None,
            (_, _, Side::Files) => Buffer::Tree(&self.tree),
            (_, _, Side::Changes) => Buffer::Changes(&tab?.changes),
        })
    }

    pub fn areas(&self) -> Areas {
        areas(self.size, self.side_open)
    }

    /// The first and last row picked in the main window.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (from, to) = (self.visual?, self.windows[MAIN].row);
        Some((from.min(to), from.max(to)))
    }

    /// Keys go to the agent.
    pub fn typing(&self) -> bool {
        self.mode == Mode::Terminal && self.focus == MAIN && self.shown.is_none()
    }
}

/// Where everything is on a client's screen.
pub struct Areas {
    pub tabs: Rect,
    pub main: Rect,
    /// The side column, and the list in it: a cell in from either side,
    /// above a row kept for a hint. Empty on a narrow screen.
    pub side: Rect,
    pub list: Rect,
    /// The statusline, under the main window.
    pub bottom: Rect,
    /// The command line, under the statusline and as wide.
    pub command: Rect,
}

/// The side column is on the right, one blank column away and the full
/// height. Left of it the tabs get the top row, the command line the bottom
/// one with the statusline above it, and the main window the rest but a
/// blank row above the statusline.
pub fn areas(size: Size, side_open: bool) -> Areas {
    let (cols, rows) = (size.cols, size.rows);
    // The side column runs the whole height; the main window has the tab
    // row above it, and the statusline and command line below, all as wide
    // as it is.
    let above = rows.saturating_sub(1);
    let upper = above.saturating_sub(1);
    let (left, side) = match side_open && cols >= MIN_WIDTH_FOR_SIDE {
        true => (
            cols - SIDE_WIDTH - 1,
            Rect::new(cols - SIDE_WIDTH, 0, SIDE_WIDTH, rows),
        ),
        false => (cols, Rect::default()),
    };
    let command = Rect::new(0, above, left, rows.min(1));
    let tabs = Rect::new(0, 0, left, upper.min(1));
    // A blank row keeps the main window off the statusline, when there is
    // room for one.
    let gap = u16::from(upper - tabs.height > 1);
    let main = Rect::new(0, tabs.height, left, upper - tabs.height - gap);
    let bottom = Rect::new(0, upper, left, above.min(1));
    let list = match side.is_empty() {
        true => Rect::default(),
        false => Rect::new(side.x + 1, 0, side.width - 2, rows.saturating_sub(1)),
    };
    Areas {
        tabs,
        main,
        side,
        list,
        bottom,
        command,
    }
}

/// The agent's share of a client's screen: the main window.
pub fn agent_size(size: Size, side_open: bool) -> Size {
    let main = areas(size, side_open).main;
    Size {
        cols: main.width.max(1),
        rows: main.height.max(1),
    }
}

pub struct App {
    /// Of agents to start, those whose hooks are not installed: asked of
    /// their files each time, as they are installed while vilu runs.
    pub without_hooks: fn(&[Start]) -> Vec<(String, &'static str)>,
    /// A tab began to call for you out of sight: the clients' terminals
    /// ring once.
    bell: bool,
    pub started: Instant,
    pub tabs: Vec<Tab>,
    /// By client id.
    views: HashMap<usize, View>,
    /// The tab a client last looked at, for the next client to attach.
    recent: Option<usize>,
    next_id: usize,
    events: Events,
    news: UnboundedSender<News>,
    /// What a tab runs: the agent and its arguments.
    agent: (String, Vec<String>),
    /// What `y` kept for `p`: one for every client, as vim's is.
    register: String,
    /// What was last searched for, also one for every client.
    search: String,
    /// It was asked for with `?`: `n` goes back, and `N` on.
    search_back: bool,
    /// It was asked for with `*` or `#`: a word, not part of a longer one.
    search_word: bool,
    /// The keys, and text for the program by name.
    pub config: Config,
    /// What is wrong with the config file, said to every client until it
    /// is mended.
    config_error: Option<String>,
}

impl App {
    /// An app whose tabs run `agent`. Their terminals tell `events` what
    /// they do, and work done to the side reports to `news`.
    pub fn new(agent: (String, Vec<String>), events: Events, news: UnboundedSender<News>) -> App {
        App {
            without_hooks: crate::hooks::without_hooks,
            bell: false,
            started: Instant::now(),
            tabs: Vec::new(),
            views: HashMap::new(),
            recent: None,
            next_id: 0,
            events,
            news,
            agent,
            register: String::new(),
            search: String::new(),
            search_back: false,
            search_word: false,
            config: Config::default(),
            config_error: None,
        }
    }

    /// Take the config that was read, or say what is wrong with it and keep
    /// the one there is.
    pub fn set_config(&mut self, config: Result<Config, String>) {
        let mended = self.config_error.take();
        match config {
            Ok(config) => self.config = config,
            Err(err) => self.config_error = Some(err),
        }
        for view in self.views.values_mut() {
            if view.message.is_some() && view.message == mended {
                view.message = None;
            }
            if self.config_error.is_some() {
                view.message.clone_from(&self.config_error);
            }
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
        let here = std::env::current_dir().unwrap_or_else(|_| "/".into());
        let view = View {
            size,
            tab: None,
            mode: Mode::Normal,
            command: None,
            completion: None,
            message: self.config_error.clone(),
            focused: true,
            pending: Vec::new(),
            count: 0,
            side: Side::Files,
            side_open: true,
            tree: Tree::new(here.clone()),
            windows: [Window::default(); 2],
            focus: MAIN,
            shown: None,
            visual: None,
            left: None,
        };
        self.views.insert(client, view);
        // With no tab yet, the start screen, as vim's: `:tabnew` opens one.
        if let Some(tab) = self.recent.or(self.tabs.first().map(|tab| tab.id)) {
            self.show_tab(client, Some(tab));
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

    /// Show tab `id` in a client, from the start: its folder's files in the
    /// side column, its agent in the main window, typed to.
    fn show_tab(&mut self, client: usize, id: Option<usize>) {
        let tab = id.and_then(|id| self.tabs.iter().find(|tab| tab.id == id));
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let cwd = tab.map(|tab| tab.cwd.clone());
        if view.tab != id || cwd.as_ref() != Some(&view.tree.root) {
            if let Some(cwd) = cwd {
                view.tree = Tree::new(cwd);
            }
            view.windows = [Window::default(); 2];
        }
        view.tab = id;
        view.put_away();
        view.focus = MAIN;
        view.pending.clear();
        view.mode = match id {
            Some(_) => Mode::Terminal,
            None => Mode::Normal,
        };
        self.fit(client);
    }

    /// Lay out a client's windows for its size, and give the tab it shows
    /// that size: the last client to look at a tab or type to it decides.
    fn fit(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let areas = view.areas();
        view.windows[MAIN].area = areas.main;
        view.windows[SIDE].area = areas.list;
        if !view.windows[view.focus].is_visible() {
            view.focus = MAIN;
        }
        let size = agent_size(view.size, view.side_open);
        if let Some(tab) = view
            .tab
            .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id))
        {
            tab.terminal.resize(size);
            self.recent = Some(tab.id);
        }
        self.sync(client);
    }

    /// Keep each of a client's cursors inside what its window shows, and in
    /// view.
    fn sync(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        // What it shows has been seen.
        if view.shown.is_none()
            && view.focused
            && let Some(tab) = view
                .tab
                .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id))
        {
            tab.rang = false;
        }
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        // A selection lasts as long as the main window is being read.
        if view.focus != MAIN || view.buffer(tab, MAIN).is_none() {
            view.visual = None;
        }
        for at in [MAIN, SIDE] {
            let mut window = view.windows[at];
            if let Some(buffer) = view.buffer(tab, at) {
                window.sync(&buffer);
            }
            view.windows[at] = window;
        }
    }

    fn sync_all(&mut self) {
        let clients: Vec<usize> = self.views.keys().copied().collect();
        for client in clients {
            self.sync(client);
        }
    }

    /// Start an agent in `cwd`, in a new tab the client then shows.
    /// A new tab in `cwd`, shown to `client`; with a command, typed to its
    /// shell, as you would.
    /// An agent that cannot say its session is given one, to resume.
    fn open(&mut self, client: usize, cwd: PathBuf, start: Option<Start>) {
        let Some(view) = self.views.get(&client) else {
            return;
        };
        match self.spawn(cwd, agent_size(view.size, view.side_open)) {
            Ok(id) => {
                let without_hooks = (self.without_hooks)(start.as_slice()).pop();
                self.begin(start);
                self.show_tab(client, Some(id));
                if let (Some((name, word)), Some(view)) =
                    (without_hooks, self.views.get_mut(&client))
                {
                    view.message = Some(crate::hooks::note(&name, word));
                }
            }
            Err(err) => {
                let message = format!("could not start {}: {err}", self.agent.0);
                if let Some(view) = self.views.get_mut(&client) {
                    view.message = Some(message);
                }
            }
        }
    }

    /// Start an agent in the tab just opened: its command typed to the
    /// shell, as you would.
    fn begin(&mut self, start: Option<Start>) {
        if let (Some((name, command)), Some(tab)) = (start, self.tabs.last_mut()) {
            let (command, session) = agents::begin(&name, &command);
            tab.terminal.write(format!("{command}\r").into_bytes());
            tab.agent = Some(name);
            tab.session = session;
            tab.resuming = tab.session.is_some();
        }
    }

    /// A new tab in `cwd`, at the end, running what tabs run.
    fn spawn(&mut self, cwd: PathBuf, size: Size) -> std::io::Result<usize> {
        let id = self.next_id;
        self.next_id += 1;
        let terminal = Terminal::spawn(
            id,
            size,
            self.agent.clone(),
            Some(cwd.clone()),
            // Where `vilu set-state` reports to, from anything run in the tab.
            vec![
                ("VILU_TAB".into(), id.to_string()),
                (
                    "VILU_SOCKET".into(),
                    crate::server::socket().to_string_lossy().into_owned(),
                ),
            ],
            self.events.clone(),
        )?;
        self.tabs.push(Tab {
            id,
            name: folder_name(&cwd),
            cwd,
            terminal,
            changes: Changes::default(),
            watch: None,
            watched: None,
            asking: false,
            stale: true,
            age: 0,
            rang: false,
            printed: false,
            against: None,
            state: None,
            since: None,
            said: None,
            session: None,
            resuming: false,
            agent_cwd: None,
            hooked: false,
            ran: false,
            gone: false,
            died: false,
            agent: None,
            parent: None,
            pending: None,
            fresh: false,
            given: None,
        });
        Ok(id)
    }

    /// Open the tabs saved last time, in their folders, and make the one
    /// that was shown the one the next client sees. Those whose folder is
    /// gone are left out.
    pub fn reopen(&mut self, saved: &Saved) {
        // Until a client sets it, the size of a usual terminal.
        let size = agent_size(Size { cols: 80, rows: 24 }, true);
        for (at, (folder, session)) in saved.tabs.iter().enumerate() {
            if !folder.is_dir() {
                continue;
            }
            let Ok(id) = self.spawn(folder.clone(), size) else {
                continue;
            };
            // The agent that ran there goes on where it was.
            let resume = session.as_ref().and_then(|session| {
                let installed = agents::installed(&self.config.agents);
                let (_, command) = installed.iter().find(|(name, _)| *name == session.agent)?;
                agents::resume(&session.agent, command, &session.id)
            });
            if let (Some(resume), Some(tab)) = (resume, self.tabs.last_mut()) {
                tab.terminal.write(format!("{resume}\r").into_bytes());
                tab.session = session.clone();
                tab.resuming = true;
            }
            if at == saved.shown || self.recent.is_none() {
                self.recent = Some(id);
            }
        }
    }

    /// What to save for the next start: each tab's folder, where its
    /// program is now if that is known, its agent's session while the
    /// agent runs, and the one looked at last. An agent that ended leaves
    /// its tab a shell: what runs there next is not that session.
    pub fn saved(&mut self) -> Saved {
        for tab in &mut self.tabs {
            match tab.terminal.busy() {
                true => {
                    tab.resuming = false;
                    tab.ran = true;
                }
                false if !tab.resuming => {
                    tab.session = None;
                    tab.agent_cwd = None;
                    tab.changes.editing = None;
                    // Its agent was there and is not: nothing more comes of
                    // what it was doing, or of what it was asking.
                    if std::mem::take(&mut tab.ran) {
                        tab.gone = true;
                        tab.agent = None;
                        if tab.state.is_some() {
                            tab.state = None;
                            tab.since = Some(Instant::now());
                            tab.said = Some("the agent exited".into());
                            tab.died = true;
                        }
                    }
                }
                false => {}
            }
        }
        let tabs = self
            .tabs
            .iter()
            .map(|tab| {
                let folder = tab.terminal.cwd().unwrap_or_else(|| tab.cwd.clone());
                (folder, tab.session.clone())
            })
            .collect();
        let shown = self
            .recent
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id))
            .unwrap_or(0);
        Saved { tabs, shown }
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
            .iter()
            .filter(|(_, view)| view.tab == Some(id))
            .map(|(client, _)| *client)
            .collect();
        for client in moved {
            self.show_tab(client, next);
        }
    }

    pub fn on_event(&mut self, client: usize, event: &Event) -> Action {
        let action = match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(client, *key),
            Event::Paste(text) => self.on_paste(client, text),
            Event::FocusGained | Event::FocusLost => {
                if let Some(view) = self.views.get_mut(&client) {
                    view.focused = *event == Event::FocusGained;
                }
                Action::Redraw
            }
            _ => Action::Nothing,
        };
        self.sync(client);
        action
    }

    fn on_paste(&mut self, client: usize, text: &str) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        if let Some(command) = &mut view.command {
            command.push_str(&text.replace(['\r', '\n'], " "));
            return Action::Redraw;
        }
        if view.typing()
            && let Some(id) = view.tab
        {
            self.fit(client);
            if let Some(tab) = self.tab(id) {
                tab.terminal.paste(text);
            }
        }
        Action::Nothing
    }

    /// Keys go to what is typed after `:` or `/`, then to the keys of the
    /// mode; in TERMINAL mode, every one that is not bound goes on to the
    /// program.
    fn on_key(&mut self, client: usize, pressed: KeyEvent) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        if view.command.is_some() {
            return self.on_command_key(client, pressed);
        }
        let typing = view.typing();
        let key = config::normal(pressed);
        // A number before a key; `0` alone is a key of its own.
        // After the window key too, as vim has `Ctrl-w 3gt`: the one place a
        // number is ours while typing to the program.
        let windowed = matches!(view.pending[..], [first] if first == self.config.window_key
            || (!typing && first == KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL)));
        if let KeyCode::Char(digit @ '0'..='9') = key.code
            && key.modifiers.is_empty()
            && (windowed || (!typing && view.pending.is_empty()))
            && (digit != '0' || view.count > 0)
        {
            let digit = digit as usize - '0' as usize;
            view.count = view.count.saturating_mul(10).saturating_add(digit);
            return Action::Redraw;
        }
        view.pending.push(key);
        let map = match typing {
            true => &self.config.terminal,
            false => &self.config.normal,
        };
        // Keys that are bound and also start a longer binding, as `y` and
        // `yy`: at once while lines are picked, else they wait for the rest.
        let longer = |pending: &Vec<KeyEvent>| {
            map.keys()
                .any(|keys| keys.len() > pending.len() && keys.starts_with(pending))
        };
        let waits = view.visual.is_none() && longer(&view.pending);
        if let Some(bind) = map.get(&view.pending).filter(|_| !waits).cloned() {
            view.pending.clear();
            view.message = None;
            let count = std::mem::take(&mut view.count);
            return match bind {
                Bind::Act(act) => self.act(client, act, count),
                Bind::Command(line) => self.run(client, &line),
            };
        }
        if !map.keys().any(|keys| keys.starts_with(&view.pending)) {
            // Keys that lead to nothing are dropped, but for those typed to
            // the program, which are the program's: one key, or what began
            // with a key other than the window key, as Ctrl-\ does.
            let mut keys = std::mem::take(&mut view.pending);
            view.count = 0;
            if typing && (keys.len() == 1 || keys[0] != self.config.window_key) {
                keys.pop();
                for key in keys {
                    self.send_key(client, key);
                }
                return self.send_key(client, pressed);
            }
        }
        Action::Redraw
    }

    /// Do what keys are bound to, `count` being the number typed before.
    fn act(&mut self, client: usize, act: Act, count: usize) -> Action {
        use Act::*;
        let times = count.max(1);
        if let Some(action) = self.page(client, act, times) {
            return action;
        }
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let half = (view.windows[view.focus].area.height as isize / 2).max(1);
        match act {
            Left => return self.repeat(times, |app| app.across(client, 'h')),
            Right => return self.repeat(times, |app| app.across(client, 'l')),
            LineStart => return self.across(client, '0'),
            LineEnd => return self.across(client, '$'),
            Down => return self.motion(client, Motion::Down(times)),
            Up => return self.motion(client, Motion::Up(times)),
            WordNext | WordBack | WordEnd => {
                let c = match act {
                    WordNext => 'w',
                    WordBack => 'b',
                    _ => 'e',
                };
                return self.repeat(times, |app| app.motion(client, Motion::Word(c)));
            }
            Top | Bottom if count > 0 => return self.go_to(client, count),
            Top => return self.motion(client, Motion::Row(0)),
            Bottom => return self.motion(client, Motion::Row(usize::MAX)),
            HalfPageDown => return self.motion(client, Motion::Scroll(half)),
            HalfPageUp => return self.motion(client, Motion::Scroll(-half)),
            // As vim's: a page, less two rows to keep your place by.
            PageDown | PageUp => {
                let page = (half * 2 - 2).max(1);
                let by = if act == PageDown { page } else { -page };
                return self.repeat(times, |app| app.motion(client, Motion::Scroll(by)));
            }
            ParagraphNext | ParagraphBack => {
                let motion = Motion::Paragraph(act == ParagraphNext);
                return self.repeat(times, |app| app.motion(client, motion));
            }
            ScreenTop => return self.motion(client, Motion::Screen('H')),
            ScreenMiddle => return self.motion(client, Motion::Screen('M')),
            ScreenBottom => return self.motion(client, Motion::Screen('L')),
            ScrollTop => return self.motion(client, Motion::Place('t')),
            ScrollCenter => return self.motion(client, Motion::Place('z')),
            ScrollBottom => return self.motion(client, Motion::Place('b')),
            FirstNonBlank => return self.across(client, '^'),
            NextChange | PrevChange => {
                return self.repeat(times, |app| app.hunk(client, act == NextChange));
            }
            // With a count, the tab with that number.
            NextTab if count > 0 => {
                let id = self.tabs.get(count - 1).map(|tab| tab.id);
                if id.is_some() {
                    self.show_tab(client, id);
                }
            }
            NextTab => return self.step(client, 1),
            PrevTab => return self.step(client, -(times as isize)),
            FocusLeft => {
                // From the side, or from typing: it was live until now.
                let live = view.focus != MAIN || view.mode == Mode::Terminal;
                view.mode = Mode::Normal;
                view.focus = MAIN;
                if live {
                    self.read_terminal(client);
                }
            }
            FocusRight => {
                view.mode = Mode::Normal;
                self.open_side(client, true);
            }
            OtherWindow => {
                let to = if view.focus == MAIN {
                    FocusRight
                } else {
                    FocusLeft
                };
                return self.act(client, to, count);
            }
            // As vim closes the window the cursor is in: the side column,
            // or a file or diff.
            CloseSide if view.focus == SIDE => self.open_side(client, false),
            CloseSide if view.shown.is_some() => self.back(client),
            CloseSide => {}
            Detach => return Action::Detach,
            LeaveTyping => {
                view.mode = Mode::Normal;
                self.read_terminal(client);
            }
            SendWindowKey => return self.send_key(client, self.config.window_key),
            Type => match (view.focus, &view.shown, view.tab) {
                (MAIN, None, Some(_)) => view.mode = Mode::Terminal,
                (MAIN, Some(_), _) => view.message = Some("This is for reading".into()),
                _ => {}
            },
            Open => self.open_under_cursor(client),
            Parent => self.tree_up(client),
            Back => self.back(client),
            SelectLines if view.focus == MAIN && (view.shown.is_some() || view.tab.is_some()) => {
                let row = view.windows[MAIN].row;
                view.visual = match view.visual {
                    Some(_) => None,
                    None => Some(row),
                };
            }
            SelectLines => {}
            Cancel => view.visual = None,
            Yank => self.yank(client),
            // The rows from the cursor's on are picked, and yanked.
            YankLine if view.focus == MAIN && (view.shown.is_some() || view.tab.is_some()) => {
                let window = &mut view.windows[MAIN];
                let from = window.row;
                view.visual = Some(from);
                self.motion(client, Motion::Down(times - 1));
                self.yank(client);
                if let Some(view) = self.views.get_mut(&client) {
                    view.windows[MAIN].row = from;
                }
            }
            YankLine => {}
            Put => self.put(client),
            // As vim's: with lines picked, a command is about them.
            Command if view.visual.is_some() => {
                view.command = Some(format!(":{}", complete::RANGE));
            }
            Command => view.command = Some(":".into()),
            Search => view.command = Some("/".into()),
            SearchBack => view.command = Some("?".into()),
            SearchWord | SearchWordBack => {
                if let Some(word) = self.word_under_cursor(client) {
                    self.search = word;
                    self.search_word = true;
                    self.search_back = act == SearchWordBack;
                    self.find(client, true);
                }
            }
            SearchNext | SearchPrev => {
                for _ in 0..times {
                    self.find(client, act == SearchNext);
                }
            }
            Redraw => return Action::Refresh,
            NextWaiting | PrevWaiting => return self.next_waiting(client, act == NextWaiting),
        }
        Action::Redraw
    }

    /// A program that has the whole screen keeps what is off it to itself:
    /// half a page down or up asks it for that as Page Down and Page Up.
    /// `None` for what it leaves to us.
    fn page(&self, client: usize, act: Act, times: usize) -> Option<Action> {
        let view = self.views.get(&client)?;
        let tab = view.tab.and_then(|id| self.tab(id))?;
        let terminal = &tab.terminal;
        if view.focus != MAIN || view.shown.is_some() || !terminal.full_screen() {
            return None;
        }
        match act {
            Act::HalfPageDown | Act::HalfPageUp | Act::PageDown | Act::PageUp => {
                let page = match act {
                    Act::HalfPageDown | Act::PageDown => KeyCode::PageDown,
                    _ => KeyCode::PageUp,
                };
                for _ in 0..times {
                    terminal.key(KeyEvent::from(page));
                }
            }
            _ => return None,
        }
        Some(Action::Nothing)
    }

    /// Type `text` to the tab's program and press Enter, and show it doing
    /// that, in TERMINAL mode.
    fn prompt(&mut self, client: usize, text: &str) {
        if self.asked(client) {
            return;
        }
        self.back(client);
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        view.mode = Mode::Terminal;
        self.fit(client);
        let id = self.views.get(&client).and_then(|view| view.tab);
        if let Some(tab) = id.and_then(|id| self.tab(id)) {
            tab.terminal.paste(text);
            tab.terminal.key(KeyEvent::from(KeyCode::Enter));
        }
    }

    /// Do `act` this many times.
    fn repeat(&mut self, times: usize, mut act: impl FnMut(&mut App) -> Action) -> Action {
        let mut action = Action::Nothing;
        for _ in 0..times {
            action = act(self);
        }
        action
    }

    /// Go to line `line` of the focused window, counted from 1: in a diff,
    /// the row with that line of the file as it is now.
    fn go_to(&mut self, client: usize, line: usize) -> Action {
        let Some(view) = self.views.get(&client) else {
            return Action::Nothing;
        };
        let row = match (&view.shown, view.focus) {
            (Some(Shown::Diff(diff, _)), MAIN) => diff.row_of(line),
            _ => line.saturating_sub(1),
        };
        self.motion(client, Motion::Row(row))
    }

    /// A key for the tab's program. One typed to an agent waiting for you
    /// is your answer: declining stops it, and it says nothing after that.
    fn send_key(&mut self, client: usize, key: KeyEvent) -> Action {
        self.fit(client);
        let id = self.views.get(&client).and_then(|view| view.tab);
        let Some(tab) = self.tabs.iter_mut().find(|tab| Some(tab.id) == id) else {
            return Action::Nothing;
        };
        tab.terminal.key(key);
        match tab.state.take_if(|state| *state == State::Waiting) {
            Some(_) => Action::Redraw,
            None => Action::Nothing,
        }
    }

    /// Move the cursor in the focused window.
    fn motion(&mut self, client: usize, motion: Motion) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        let focus = view.focus;
        let mut window = view.windows[focus];
        if let Some(buffer) = view.buffer(tab, focus) {
            window.apply(motion, &buffer);
        }
        view.windows[focus] = window;
        Action::Redraw
    }

    /// `h`, `l`, `0` or `$`. A diff's rows have no text for the cursor to
    /// move along; these slide the text instead, as in vim when lines are
    /// not wrapped.
    fn across(&mut self, client: usize, key: char) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let window = view.windows[MAIN];
        if view.focus == MAIN
            && let Some(Shown::Diff(diff, _)) = &mut view.shown
        {
            let by = match key {
                'h' => -1,
                'l' => 1,
                '0' | '^' => isize::MIN,
                _ => isize::MAX,
            };
            diff.slide(by, window.row, window.area.width);
            return Action::Redraw;
        }
        let motion = match key {
            'h' => Motion::Left,
            'l' => Motion::Right,
            '0' => Motion::LineStart,
            '^' => Motion::FirstNonBlank,
            _ => Motion::LineEnd,
        };
        self.motion(client, motion)
    }

    /// Show the tab `by` places along, going round at either end.
    fn step(&mut self, client: usize, by: isize) -> Action {
        let Some(view) = self.views.get(&client) else {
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
        let id = self.tabs[next].id;
        // To type to it, as in vilu1.
        self.show_tab(client, Some(id));
        Action::Redraw
    }

    /// Act on the row under the cursor in the side column: a folder opens
    /// or closes, a file is shown, a change shows its diff.
    fn open_under_cursor(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        // In the agents list, to the agent, to type to it.
        if let (MAIN, Some(Shown::Agents(agents))) = (view.focus, &view.shown) {
            let row = view.windows[MAIN].row;
            if let Some(name) = agents.start(row) {
                let line = format!("tabnew {name}");
                self.run(client, &line);
                return;
            }
            let id = agents.tab(row);
            if id.is_some() {
                self.show_tab(client, id);
            }
            return;
        }
        if view.focus != SIDE {
            return;
        }
        let row = view.windows[SIDE].row;
        match view.side {
            Side::Files => {
                let Some(entry) = view.tree.entry(row) else {
                    return;
                };
                let (path, is_dir) = (entry.path.clone(), entry.is_dir);
                match is_dir {
                    true => view.tree.toggle(&path),
                    false => self.open_file(client, &path),
                }
            }
            Side::Changes => self.show_diff(client, row),
        }
    }

    /// Show a file's text in the main window, and go to it to read.
    fn open_file(&mut self, client: usize, path: &Path) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        match File::open(path) {
            Ok(file) => show(view, Shown::File(file), 0),
            Err(err) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                view.message = Some(format!("Cannot open {name}: {err}"));
            }
        }
    }

    /// Show the diff of the change on this row of the list, from its first
    /// change. It is plain until it is read again off to the side, in color.
    fn show_diff(&mut self, client: usize, row: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        let Some((git, change)) = tab.and_then(|tab| {
            let git = tab.changes.git.as_ref()?;
            Some((git, tab.changes.change(row)?.clone()))
        }) else {
            return;
        };
        let (root, against) = (git.root.clone(), git.against.clone());
        let diff = Diff::new(
            change.clone(),
            git::diff(&root, &change, against.as_deref()),
        );
        let start = diff.first_change();
        show(view, Shown::Diff(diff, root), start);
    }

    /// In a diff, go to the next run of changes or the one before, and past
    /// either end of the file's, to the next file's or the one before.
    fn hunk(&mut self, client: usize, forward: bool) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let Some(Shown::Diff(diff, _)) = &view.shown else {
            return Action::Redraw;
        };
        if let Some(row) = diff.hunk(view.windows[MAIN].row, forward) {
            view.focus = MAIN;
            return self.motion(client, Motion::Row(row));
        }
        let file = diff.file.clone();
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        let Some(changes) = tab.map(|tab| &tab.changes) else {
            return Action::Redraw;
        };
        let at = (1..changes.line_count()).find(|&row| changes.change(row) == Some(&file));
        let to = at.and_then(|at| {
            if forward {
                at.checked_add(1)
            } else {
                at.checked_sub(1)
            }
        });
        match to.filter(|&to| changes.change(to).is_some()) {
            Some(row) => {
                self.show_diff(client, row);
                if let Some(view) = self.views.get_mut(&client) {
                    view.windows[SIDE].row = row;
                }
            }
            None => view.message = Some("No more changes".into()),
        }
        Action::Redraw
    }

    /// Back from a file or diff to the agent, as from a jump in vim.
    /// What `y` keeps for `p` to type for the agent: the lines picked in a
    /// file or diff, as `path:12-14`, which any agent reads; lines a diff
    /// shows the file has lost, as they were.
    fn selection_text(&self, client: usize) -> Option<String> {
        let view = self.views.get(&client)?;
        let (first, last) = view.selection()?;
        let cwd = view
            .tab
            .and_then(|id| self.tab(id))
            .map(|tab| tab.cwd.as_path());
        let reference = |path: &Path, lines: Option<(usize, usize)>| {
            let path = cwd
                .and_then(|cwd| path.strip_prefix(cwd).ok())
                .unwrap_or(path)
                .display();
            match lines {
                Some((one, other)) if one == other => format!("{path}:{one} "),
                Some((one, other)) => format!("{path}:{one}-{other} "),
                None => format!("{path} "),
            }
        };
        let Some(shown) = &view.shown else {
            // Text in the terminal itself, as it is.
            let terminal = &view.tab.and_then(|id| self.tab(id))?.terminal;
            let picked: Vec<String> = (first..=last).map(|row| terminal.line_text(row)).collect();
            return Some(match picked.len() {
                1 => format!("{} ", picked[0]),
                _ => format!("{}\n", picked.join("\n")),
            });
        };
        Some(match shown {
            // Rows of the list, as they read.
            Shown::Agents(agents) => {
                let rows: Vec<String> = (first..=last).map(|row| agents.line_text(row)).collect();
                format!("{}\n", rows.join("\n"))
            }
            // vilu's own text, such as :help, has no file to point at.
            Shown::File(file) if file.own() => {
                let rows: Vec<String> = (first..=last).map(|row| file.line_text(row)).collect();
                format!("{}\n", rows.join("\n"))
            }
            Shown::File(file) => reference(file.path(), Some((first + 1, last + 1))),
            Shown::Diff(diff, root) => {
                let path = root.join(&diff.file.path);
                match diff.lines_now(first, last) {
                    Some(numbers) => reference(&path, Some(numbers)),
                    None => {
                        let lost: Vec<String> = diff
                            .lines_before(first, last)
                            .iter()
                            .map(|line| format!("-{line}"))
                            .collect();
                        format!(
                            "{}\n{}\n",
                            reference(&path, None).trim_end(),
                            lost.join("\n")
                        )
                    }
                }
            }
        })
    }

    /// Keep what is picked for `p`, and stop picking.
    fn yank(&mut self, client: usize) {
        let text = self.selection_text(client);
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        if let (Some((first, last)), Some(text)) = (view.selection(), text) {
            self.register = text;
            view.message = Some(match last - first {
                0 => "1 line yanked".into(),
                n => format!("{} lines yanked", n + 1),
            });
        }
        view.visual = None;
    }

    /// Type what was yanked into the tab's program, and go back to it to say
    /// what to do with it. Enter is left to you.
    fn put(&mut self, client: usize) {
        if self.register.is_empty() {
            if let Some(view) = self.views.get_mut(&client) {
                view.message = Some("Nothing in register \"".into());
            }
            return;
        }
        if self.asked(client) {
            return;
        }
        self.back(client);
        if let Some(view) = self.views.get_mut(&client) {
            view.mode = Mode::Terminal;
            view.focus = MAIN;
        }
        self.fit(client);
        let id = self.views.get(&client).and_then(|view| view.tab);
        if let Some(tab) = id.and_then(|id| self.tab(id)) {
            tab.terminal.paste(&self.register);
        }
    }

    fn back(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        view.visual = None;
        if view.put_away() || view.focus != MAIN {
            view.focus = MAIN;
            if view.tab.is_some() {
                view.mode = Mode::Terminal;
            }
        }
    }

    /// In the files: list the folder above, with the cursor on where we were.
    fn tree_up(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        if view.focus == SIDE
            && view.side == Side::Files
            && let Some(row) = view.tree.go_up()
        {
            let window = &mut view.windows[SIDE];
            (window.row, window.col) = (row, 0);
        }
    }

    fn show_in_side(&mut self, client: usize, side: Side) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        if view.side != side {
            view.side = side;
            let window = &mut view.windows[SIDE];
            (window.row, window.col, window.top) = (0, 0, 0);
        }
        self.open_side(client, true);
    }

    /// Show the side column and go to it, or close it and go back to the
    /// main window; the agent takes the room that is left.
    fn open_side(&mut self, client: usize, open: bool) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        view.side_open = open;
        view.focus = if open { SIDE } else { MAIN };
        self.fit(client);
        if !open {
            self.read_terminal(client);
        }
    }

    /// Start reading the tab's terminal where its screen is, with the
    /// cursor on its cursor, as vim does on leaving Terminal mode.
    fn read_terminal(&mut self, client: usize) {
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let Some(tab) = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
        else {
            return;
        };
        if view.shown.is_none() {
            let (row, col, top) = tab.terminal.cursor();
            let window = &mut view.windows[MAIN];
            (window.row, window.col, window.top) = (row, col, top);
        }
        self.sync(client);
    }

    fn on_command_key(&mut self, client: usize, key: KeyEvent) -> Action {
        let tab = matches!(key.code, KeyCode::Tab | KeyCode::BackTab);
        let fresh = match self.views.get(&client) {
            Some(view) if tab && view.completion.is_none() => view
                .command
                .as_deref()
                .and_then(|line| self.completions(line)),
            _ => None,
        };
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        if !tab {
            view.completion = None;
        }
        let Some(command) = &mut view.command else {
            return Action::Nothing;
        };
        match key.code {
            // As vim's 'wildchar': Tab puts in the first name that fits,
            // then the next; Shift-Tab the one before.
            KeyCode::Tab | KeyCode::BackTab => {
                let forward = key.code == KeyCode::Tab;
                if let Some(mut completion) = fresh {
                    if !forward {
                        completion.step(false);
                    }
                    view.completion = Some(completion);
                } else if let Some(completion) = &mut view.completion {
                    completion.step(forward);
                }
                if let Some(completion) = &view.completion {
                    *command = completion.line();
                }
            }
            KeyCode::Char('c') if key.modifiers == KeyModifiers::CONTROL => view.command = None,
            // As on vim's command line: all that was typed taken back, or
            // the last word of it.
            KeyCode::Char('u') if key.modifiers == KeyModifiers::CONTROL => command.truncate(1),
            KeyCode::Char('w') if key.modifiers == KeyModifiers::CONTROL => {
                let typed = command[1..].trim_end();
                let word = typed.rfind(' ').map_or(0, |space| space + 1);
                command.truncate(1 + word);
            }
            // Other keys with Ctrl or Alt mean nothing here: not letters.
            KeyCode::Char(_)
                if key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {}
            KeyCode::Char(c) => command.push(c),
            // Backspace on nothing gives up, as Esc does.
            KeyCode::Backspace if command.len() <= 1 => view.command = None,
            KeyCode::Backspace => {
                command.pop();
            }
            KeyCode::Esc => view.command = None,
            KeyCode::Enter => {
                let line = view.command.take().unwrap_or_default();
                return match line.split_at(1) {
                    (":", line) => self.run(client, line),
                    (way, pattern) => {
                        // With nothing typed, the last search again.
                        if !pattern.is_empty() {
                            self.search = pattern.to_string();
                            self.search_word = false;
                        }
                        self.search_back = way == "?";
                        self.find(client, true);
                        Action::Redraw
                    }
                };
            }
            _ => {}
        }
        Action::Redraw
    }

    /// The word the cursor is on in the focused window, or the next one in
    /// its row, as `*` takes it.
    fn word_under_cursor(&self, client: usize) -> Option<String> {
        let view = self.views.get(&client)?;
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        let window = &view.windows[view.focus];
        let text: Vec<char> = view
            .buffer(tab, view.focus)?
            .line_text(window.row)
            .chars()
            .collect();
        let of_word = |c: &char| c.is_alphanumeric() || *c == '_';
        let on = (window.col..text.len()).find(|&at| of_word(&text[at]))?;
        let start = (0..=on).rev().take_while(|&at| of_word(&text[at])).last()?;
        let word: String = text[start..].iter().take_while(|c| of_word(c)).collect();
        Some(word)
    }

    /// Go to the next row of the focused window that has what was last
    /// searched for, or the one before, round the ends: on, as `n` goes, is
    /// back after `?`. Capitals in it must match; without any, either case
    /// does.
    fn find(&mut self, client: usize, on: bool) {
        let (forward, word) = (on != self.search_back, self.search_word);
        let pattern = &self.search;
        let Some(view) = self.views.get_mut(&client) else {
            return;
        };
        let tab = view
            .tab
            .and_then(|id| self.tabs.iter().find(|t| t.id == id));
        let Some(buffer) = view.buffer(tab, view.focus).filter(|_| !pattern.is_empty()) else {
            return;
        };
        let fold = !pattern.contains(char::is_uppercase);
        let (rows, row) = (buffer.line_count(), view.windows[view.focus].row);
        let found = (1..=rows).find_map(|step| {
            let at = (if forward {
                row + step
            } else {
                row + rows - step
            }) % rows;
            let text = buffer.search_text(at);
            let text = if fold { text.to_lowercase() } else { text };
            let of_word = |c: char| c.is_alphanumeric() || c == '_';
            let (byte, _) = text.match_indices(pattern.as_str()).find(|(byte, found)| {
                let before = text[..*byte].chars().next_back();
                let after = text[byte + found.len()..].chars().next();
                !word || !(before.is_some_and(of_word) || after.is_some_and(of_word))
            })?;
            Some((at, text[..byte].chars().count()))
        });
        let focus = view.focus;
        match found {
            Some((row, col)) => (view.windows[focus].row, view.windows[focus].col) = (row, col),
            None => view.message = Some(format!("Pattern not found: {pattern}")),
        }
    }

    /// The agent is asking you something: what vilu types would be taken
    /// for the answer. Said in `client`, and whether it is so.
    fn asked(&mut self, client: usize) -> bool {
        let id = self.views.get(&client).and_then(|view| view.tab);
        let asked = id
            .and_then(|id| self.tab(id))
            .is_some_and(|tab| tab.state == Some(State::Waiting));
        if let (true, Some(view)) = (asked, self.views.get_mut(&client)) {
            view.message = Some("The agent is asking you something: Ctrl-o goes to it".into());
        }
        asked
    }

    /// What `:'<,'>text` says to the agent: the lines picked, then `text`,
    /// or the prompt of that name. A diff's lines go with it as they are
    /// shown, if they are few: the file may have changed by the time the
    /// agent looks.
    fn remark(&self, client: usize, text: &str) -> Option<String> {
        let text = self.config.prompts.get(text).map_or(text, String::as_str);
        let view = self.views.get(&client)?;
        let (first, last) = view.selection()?;
        let picked = self.selection_text(client)?;
        let picked = picked.trim_end();
        Some(match &view.shown {
            Some(Shown::Diff(diff, _)) if last - first < QUOTED => {
                let head = picked.lines().next().unwrap_or_default().trim_end();
                format!("{head}\n{}\n{text}", diff.quoted(first, last).join("\n"))
            }
            _ if picked.contains('\n') => format!("{picked}\n{text}"),
            _ => format!("{picked} {text}"),
        })
    }

    /// `:'<,'>text`: say it to the tab's agent about the lines picked, and
    /// stay where they are read.
    fn comment(&mut self, client: usize, text: &str) -> Action {
        let id = self.views.get(&client).and_then(|view| view.tab);
        let (Some(said), Some(id)) = (self.remark(client, text), id) else {
            return Action::Redraw;
        };
        if text.is_empty() || self.asked(client) {
            return Action::Redraw;
        }
        // On the row below: the lines, and what was said of them.
        let shown = self.config.prompts.get(text).map_or(text, String::as_str);
        let head = said.lines().next().unwrap_or_default().trim_end();
        let head = head.strip_suffix(shown).unwrap_or(head).trim_end();
        let told = format!("Said of {head}: {}", shown.replace('\n', " "));
        if let Some(tab) = self.tab(id) {
            tab.terminal.paste(&said);
            tab.terminal.key(KeyEvent::from(KeyCode::Enter));
            if tab.hooked {
                self.set_state(id, State::Working, None);
            }
        }
        if let Some(view) = self.views.get_mut(&client) {
            view.visual = None;
            view.message = Some(told);
        }
        Action::Redraw
    }

    /// Run a `:` command typed in `client`.
    fn run(&mut self, client: usize, line: &str) -> Action {
        let line = line.trim();
        if let Some(text) = line.strip_prefix(complete::RANGE) {
            return self.comment(client, text.trim());
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let Some(view) = self.views.get(&client) else {
            return Action::Nothing;
        };
        let (shown_tab, reading, in_side) = (view.tab, view.shown.is_some(), view.focus == SIDE);
        // The folder under the cursor in the files, or where the tab is, or
        // else where the server is.
        let tree = &view.tree;
        let under_cursor = (view.focus == SIDE && view.side == Side::Files).then(|| {
            match tree.entry(view.windows[SIDE].row) {
                Some(entry) if entry.is_dir => entry.path.clone(),
                Some(entry) => entry.path.parent().unwrap_or(&tree.root).to_path_buf(),
                None => tree.root.clone(),
            }
        });
        let here = under_cursor
            .or_else(|| {
                shown_tab
                    .and_then(|id| self.tab(id))
                    .map(|tab| tab.cwd.clone())
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| "/".into());
        let message = match word {
            "" => None,
            "detach" => return Action::Detach,
            // As vim's :qa: every tab closed, unless an agent is at work in
            // one; then the server stops.
            "qa" | "qa!" | "qall" | "qall!" | "wqa" | "wqa!" | "wqall" | "wqall!" | "xa"
            | "xa!" | "xall" | "xall!" => {
                let running = self.tabs.iter().filter(|tab| tab.terminal.busy()).count();
                if running > 0 && !word.ends_with('!') {
                    let s = if running == 1 { "" } else { "s" };
                    Some(format!(
                        "Still running in {running} tab{s}; :qa! stops them, :detach leaves them"
                    ))
                } else {
                    let ids: Vec<usize> = self.tabs.iter().map(|tab| tab.id).collect();
                    for id in ids {
                        self.close(id);
                    }
                    return Action::Stop;
                }
            }
            // As vim closes the window the cursor is in: the side column,
            // a file or diff, or the tab, but not an agent at work in it.
            "tabn" | "tabnext" => return self.step(client, 1),
            "tabp" | "tabprevious" | "tabN" | "tabNext" => return self.step(client, -1),
            "noh" | "nohlsearch" => None,
            "q" | "q!" | "quit" | "quit!" | "wq" | "wq!" | "x" | "x!" | "clo" | "close"
                if in_side =>
            {
                self.open_side(client, false);
                None
            }
            "q" | "q!" | "quit" | "quit!" | "wq" | "wq!" | "x" | "x!" | "clo" | "close"
                if reading =>
            {
                self.back(client);
                None
            }
            // As vim's E444: the tab's own window is closed with the tab.
            "clo" | "close" => Some("Cannot close last window".to_string()),
            "q" | "q!" | "quit" | "quit!" | "wq" | "wq!" | "x" | "x!" | "tabc" | "tabc!"
            | "tabclose" | "tabclose!" => {
                let busy = shown_tab
                    .and_then(|id| self.tab(id))
                    .is_some_and(|tab| tab.terminal.busy());
                match shown_tab {
                    Some(_) if busy && !word.ends_with('!') => {
                        Some("Still running; :q! stops it, :detach leaves it".to_string())
                    }
                    Some(id) => {
                        self.close(id);
                        if self.tabs.is_empty() {
                            return Action::Stop;
                        }
                        None
                    }
                    None => return Action::Stop,
                }
            }
            "files" => {
                self.show_in_side(client, Side::Files);
                None
            }
            "h" | "help" => {
                if let Some(view) = self.views.get_mut(&client) {
                    let help = File::text(Path::new("help"), HELP);
                    show(view, Shown::File(help), 0);
                }
                None
            }
            "agents" | "tabs" | "ls" => {
                let starts = agents::installed(&self.config.agents);
                if let Some(view) = self.views.get_mut(&client) {
                    let without_hooks = (self.without_hooks)(&starts);
                    let agents = Agents::of(&self.tabs, Some(starts)).without_hooks(without_hooks);
                    let row = shown_tab.map_or(0, |id| agents.row_of(id));
                    show(view, Shown::Agents(agents), row);
                }
                None
            }
            "changes" => {
                let name = rest.trim();
                match name.is_empty() || name == "pr" || git::is_commit(&here, name) {
                    true => {
                        if let Some(tab) =
                            self.tabs.iter_mut().find(|tab| Some(tab.id) == shown_tab)
                        {
                            // `pr` is what it shows by itself: since the
                            // branch left the main one.
                            let chosen = !name.is_empty() && name != "pr";
                            tab.against = chosen.then(|| name.to_string());
                            tab.stale = true;
                        }
                        self.show_in_side(client, Side::Changes);
                        None
                    }
                    false => Some(format!("Not a commit: {name}")),
                }
            }
            // `:worktree branch [Agent]`
            "worktree" => {
                let (branch, agent) = rest.trim().split_once(' ').unwrap_or((rest.trim(), ""));
                // The agent is known before git makes anything.
                match self.agent_named(agent.trim()) {
                    Err(err) => Some(err),
                    Ok(command) => {
                        // A checkout can take a while: off to the side.
                        let (branch, news) = (branch.to_string(), self.news.clone());
                        std::thread::spawn(move || {
                            let dir = git::worktree(&here, &branch);
                            let _ = news.send(News::Worktree {
                                client,
                                dir,
                                command,
                            });
                        });
                        None
                    }
                }
            }
            // `:tabnew [Agent] [dir]`
            "tabnew" => {
                let rest = rest.trim();
                let (first, after) = rest.split_once(' ').unwrap_or((rest, ""));
                // An agent's name starts with a capital, as a command of
                // your own does; a folder may too. Without one it is still
                // the agent, where no folder has that name.
                let capital = first.starts_with(|c: char| c.is_ascii_uppercase())
                    || (agents::named(first).is_some() && !folder(&here, first).is_dir());
                let (command, dir) = match self.agent_named(if capital { first } else { "" }) {
                    Ok(Some(command)) => (Ok(Some(command)), after.trim()),
                    Err(err) if !folder(&here, rest).is_dir() => (Err(err), ""),
                    _ => (Ok(None), rest),
                };
                let cwd = folder(&here, dir);
                match (command, cwd.is_dir()) {
                    (Err(err), _) => Some(err),
                    (Ok(command), true) => {
                        self.open(client, cwd, command);
                        None
                    }
                    (_, false) => Some(format!("no such folder: {}", cwd.display())),
                }
            }
            _ => match word.parse::<usize>() {
                Ok(line) => {
                    self.go_to(client, line);
                    None
                }
                // Text for the program that the config has a name for.
                Err(_) => match self.config.prompts.get(line).cloned() {
                    Some(text) => {
                        self.prompt(client, &text);
                        None
                    }
                    None => Some(format!("not a command: {word}")),
                },
            },
        };
        if let Some(view) = self.views.get_mut(&client)
            && message.is_some()
        {
            view.message = message;
        }
        Action::Redraw
    }

    /// What terminal `id` said.
    /// What tab `id`'s agent says it is doing, and what it said with it.
    /// Done or waiting out of sight, its tab stands out as for the bell;
    /// waiting, until it goes on. Back at work, what it said is old.
    pub fn set_state(&mut self, id: usize, state: State, said: Option<String>) -> Action {
        let seen = self.seen(id);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Action::Nothing;
        };
        let called = tab.rang || tab.state == Some(State::Waiting);
        tab.rang |= state != State::Working && !seen;
        tab.hooked = true;
        (tab.gone, tab.died) = (false, false);
        let now = (state != State::Done).then_some(state);
        // Once, as it begins to: not again for each thing it says after.
        self.bell |= !called && !seen && (tab.rang || now == Some(State::Waiting));
        if tab.state != now || tab.since.is_none() {
            tab.since = Some(Instant::now());
        }
        tab.state = now;
        if state == State::Done {
            tab.changes.editing = None;
        }
        match said {
            Some(said) => tab.said = Some(said),
            None if state == State::Working => tab.said = None,
            None => {}
        }
        self.list_agents();
        Action::Redraw
    }

    /// Tab `id`'s agent says it is idle: neither at work nor waiting, and
    /// with no call for anyone. A tab that called still does till seen.
    fn settle(&mut self, id: usize, said: Option<String>) -> Action {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Action::Nothing;
        };
        tab.hooked = true;
        (tab.gone, tab.died) = (false, false);
        if tab.state.is_some() {
            tab.since = Some(Instant::now());
        }
        tab.state = None;
        tab.said = said;
        tab.changes.editing = None;
        self.list_agents();
        Action::Redraw
    }

    /// The session of tab `id`'s agent, from its hooks.
    pub fn set_session(&mut self, id: usize, session: Session) -> Action {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.agent.get_or_insert_with(|| session.agent.clone());
            tab.session = Some(session);
            tab.hooked = true;
            (tab.gone, tab.died) = (false, false);
        }
        Action::Nothing
    }

    /// Where tab `id`'s agent works, and the file it edits, from its hooks.
    /// The tab follows it to another folder.
    pub fn set_doing(
        &mut self,
        id: usize,
        cwd: Option<PathBuf>,
        editing: Option<PathBuf>,
    ) -> Action {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Action::Nothing;
        };
        if editing.is_some() {
            tab.changes.editing = editing;
            tab.stale = true;
        }
        if let Some(cwd) = cwd.filter(|cwd| cwd.is_dir()) {
            tab.agent_cwd = Some(cwd.clone());
            self.moved(id, cwd);
            self.sync_all();
        }
        Action::Redraw
    }

    /// What Tab can complete at the end of `line`.
    fn completions(&self, line: &str) -> Option<Completion> {
        let agents = agents::installed(&self.config.agents);
        complete::complete(line, &agents, &self.config.prompts)
    }

    /// The agent `name` and its command, if a name is given: an error for
    /// a name that is an agent's yet not installed, or no agent's.
    fn agent_named(&self, name: &str) -> Result<Option<Start>, String> {
        if name.is_empty() {
            return Ok(None);
        }
        // As typed, or a known one's name in small letters.
        let name = agents::named(name).unwrap_or(name);
        let installed = agents::installed(&self.config.agents);
        if let Some(start) = installed.into_iter().find(|(known, _)| known == name) {
            return Ok(Some(start));
        }
        Err(
            match agents::KNOWN.iter().find(|(known, _)| *known == name) {
                Some((_, command)) => format!("{name} is not installed: no {command} on the PATH"),
                None => format!("Not an agent: {name}; :agents lists them"),
            },
        )
    }

    /// Take the agents list again where it is shown. Whether it was.
    fn list_agents(&mut self) -> bool {
        let mut shown = false;
        for view in self.views.values_mut() {
            if let Some(Shown::Agents(agents)) = &mut view.shown {
                agents.again(&self.tabs);
                shown = true;
            }
        }
        shown
    }

    /// Go to the next or previous tab, round the end, whose agent needs
    /// you: it waits, or finished or rang out of sight.
    fn next_waiting(&mut self, client: usize, forward: bool) -> Action {
        let Some(view) = self.views.get_mut(&client) else {
            return Action::Nothing;
        };
        let at = view
            .tab
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id))
            .unwrap_or(if forward {
                self.tabs.len().saturating_sub(1)
            } else {
                0
            });
        let count = self.tabs.len();
        let next = (1..=count)
            .map(|step| {
                &self.tabs[(if forward {
                    at + step
                } else {
                    at + count - step
                }) % count]
            })
            .find(|tab| tab.rang || tab.state == Some(State::Waiting))
            .map(|tab| tab.id);
        match next {
            Some(id) => self.show_tab(client, Some(id)),
            None => view.message = Some("No agent needs you".into()),
        }
        Action::Redraw
    }

    /// Whether a client shows tab `id`'s program, not covered by a file or
    /// diff.
    fn seen(&self, id: usize) -> bool {
        self.views
            .values()
            .any(|view| view.tab == Some(id) && view.shown.is_none() && view.focused)
    }

    /// Whether a tab began to call for you out of sight since this was last
    /// asked: the clients' terminals ring for it.
    pub fn take_bell(&mut self) -> bool {
        std::mem::take(&mut self.bell)
    }

    pub fn on_term_event(&mut self, id: usize, event: TermEvent) -> Action {
        // What a progress bar said, as the program printed it. Its end
        // leaves a question to you standing: only an agent says it was
        // answered.
        let tab = self.tab(id);
        let waiting = tab.is_some_and(|tab| tab.state == Some(State::Waiting));
        if let Some(state) = tab.and_then(|tab| tab.terminal.progress())
            && !(waiting && state == State::Done)
        {
            self.set_state(id, state, None);
        }
        // What it reported of itself, in order, as its hooks would say it.
        let reports = self.tab(id).map(|tab| tab.terminal.reports());
        for report in reports.into_iter().flatten() {
            match report.state {
                Some(state) => self.set_state(id, state, report.said),
                None => self.settle(id, report.said),
            };
        }
        let seen = self.seen(id);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return Action::Nothing;
        };
        tab.printed |= matches!(event, TermEvent::Wakeup);
        tab.fresh |= matches!(event, TermEvent::Wakeup);
        match event {
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                let name = tab.name.clone();
                for view in self.views.values_mut().filter(|v| v.tab == Some(id)) {
                    view.message = Some(format!("{name}: the agent exited"));
                }
                self.close(id);
                Action::Redraw
            }
            TermEvent::Bell => {
                tab.rang |= !seen;
                Action::Redraw
            }
            event => match tab.terminal.answer(event) {
                true => Action::Redraw,
                false => Action::Nothing,
            },
        }
    }

    /// Tab `id`'s shell is in `folder`: the tab follows, with its name, its
    /// changes, and the files of clients that were showing its old folder.
    /// Whether it had moved.
    fn moved(&mut self, id: usize, folder: PathBuf) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return false;
        };
        if tab.cwd == folder {
            return false;
        }
        let old = std::mem::replace(&mut tab.cwd, folder.clone());
        tab.name = folder_name(&folder);
        tab.stale = true;
        for view in self.views.values_mut().filter(|view| view.tab == Some(id)) {
            if view.tree.root == old {
                view.tree = Tree::new(folder.clone());
                view.windows[SIDE] = Window {
                    area: view.windows[SIDE].area,
                    ..Window::default()
                };
            }
        }
        true
    }

    /// Every half second: ask git again where something may have changed,
    /// and read again the files clients are reading. Whether anything on
    /// screen changed.
    pub fn tick(&mut self) -> bool {
        // An agent at work turns on its tab; the agents list's times go on.
        let mut changed = self
            .tabs
            .iter()
            .any(|tab| tab.state == Some(State::Working));
        changed |= self.list_agents();
        for view in self.views.values_mut() {
            if let Some(Shown::File(file)) = &view.shown
                && let Some(file) = file.reread()
            {
                view.shown = Some(Shown::File(file));
                changed = true;
            }
        }
        // Tabs whose shell may have moved: those that printed.
        let moved: Vec<(usize, PathBuf)> = self
            .tabs
            .iter_mut()
            .filter_map(|tab| {
                std::mem::take(&mut tab.printed).then_some(())?;
                // Where its agent works while it runs; else its shell.
                let agent = tab.agent_cwd.clone().filter(|_| tab.terminal.busy());
                Some((tab.id, agent.or_else(|| tab.terminal.cwd())?))
            })
            .filter(|(_, now)| now.is_dir())
            .collect();
        for (id, folder) in moved {
            changed |= self.moved(id, folder);
        }
        let ids: Vec<usize> = self.tabs.iter().map(|tab| tab.id).collect();
        for &id in &ids {
            self.ask_git(id);
        }
        for id in ids {
            changed |= self.give_prompt(id);
        }
        if changed {
            self.sync_all();
        }
        changed
    }

    /// Give tab `id`'s agent the first prompt kept for it, once it can take
    /// one: it is in front of the shell, it takes a paste as one, and it
    /// has printed nothing for a tick, as when it sits at its input. An
    /// agent whose hooks are installed has also said it started, which it
    /// does not while it still asks whether to trust the folder. Whether
    /// anything changed.
    fn give_prompt(&mut self, id: usize) -> bool {
        let hooks = self.without_hooks;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return false;
        };
        let fresh = std::mem::take(&mut tab.fresh);
        let Some((_, since)) = &tab.pending else {
            return false;
        };
        // Its hooks will speak, if it is one whose hooks are installed.
        let speaks = tab.agent.as_ref().is_some_and(|name| {
            matches!(name.as_str(), "Claude" | "Codex")
                && hooks(&[(name.clone(), String::new())]).is_empty()
        });
        let asking = tab.state == Some(State::Waiting);
        let ready = tab.terminal.busy()
            && tab.terminal.takes_paste()
            && !fresh
            && !asking
            && (tab.hooked || !speaks);
        if !ready {
            if since.elapsed() < STARTS_WITHIN {
                return false;
            }
            tab.pending = None;
            tab.said = Some("the agent did not start".into());
            tab.died = true;
            return true;
        }
        let Some((prompt, _)) = tab.pending.take() else {
            return false;
        };
        tab.terminal.paste(&prompt);
        tab.terminal.key(KeyEvent::from(KeyCode::Enter));
        if tab.hooked {
            self.set_state(id, State::Working, None);
        } else {
            tab.given = Some(Instant::now());
        }
        true
    }

    /// Ask git about tab `id`'s repository, off to the side, if it may have
    /// changed and git is not being asked already. Diffs that clients show
    /// of it are read again, and colored where they changed.
    fn ask_git(&mut self, id: usize) {
        // A diff not yet colored is waiting for this.
        let plain = self.views.values().any(|view| {
            view.tab == Some(id)
                && matches!(&view.shown, Some(Shown::Diff(diff, _)) if diff.stamp == 0)
        });
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        tab.age += 1;
        let limit = if tab.watch.is_some() {
            WATCHED_AGE
        } else {
            UNWATCHED_AGE
        };
        tab.stale |= tab.age >= limit || plain;
        if tab.asking || !tab.stale {
            return;
        }
        (tab.asking, tab.stale, tab.age) = (true, false, 0);
        let against = tab.changes.git.as_ref().and_then(|git| git.against.clone());
        let shown: Vec<_> = self
            .views
            .iter()
            .filter(|(_, view)| view.tab == Some(id))
            .filter_map(|(client, view)| match &view.shown {
                Some(Shown::Diff(diff, root)) => {
                    Some((*client, root.clone(), diff.file.clone(), diff.stamp))
                }
                _ => None,
            })
            .collect();
        let (cwd, chosen, news) = (tab.cwd.clone(), tab.against.clone(), self.news.clone());
        std::thread::spawn(move || {
            let git = git::probe(&cwd, chosen.as_deref());
            // Only diffs that differ from those shown are worth coloring.
            let diffs = shown
                .into_iter()
                .filter_map(|(client, root, file, stamp)| {
                    let lines = git::diff(&root, &file, against.as_deref());
                    (diff::stamp(&lines) != stamp).then(|| (client, Diff::highlighted(file, lines)))
                })
                .collect();
            let _ = news.send(News::Git {
                tab: id,
                git,
                diffs,
            });
        });
    }

    /// Take in work done off to the side. Whether anything on screen changed.
    pub fn on_news(&mut self, news: News) -> bool {
        match news {
            News::Git {
                tab: id,
                git,
                diffs,
            } => {
                let sender = self.news.clone();
                let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
                    return false;
                };
                tab.asking = false;
                // The whole repository is watched, or outside one, the folder.
                let root = git.as_ref().map_or(tab.cwd.clone(), |git| git.root.clone());
                if tab.watched.as_ref() != Some(&root) {
                    let report = move |change| {
                        let _ = sender.send(News::Files { tab: id, change });
                    };
                    tab.watch = Watch::new(&root, report);
                    tab.watched = Some(root);
                }
                tab.changes.git = git;
                for (client, new) in diffs {
                    if let Some(view) = self.views.get_mut(&client)
                        && view.tab == Some(id)
                        && let Some(Shown::Diff(diff, _)) = &mut view.shown
                        && diff.file == new.file
                    {
                        let shift = diff.shift;
                        *diff = new;
                        diff.shift = shift;
                    }
                }
            }
            News::Files { tab: id, change } => {
                let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
                    return false;
                };
                tab.stale = true;
                // New folders are watched once git has been asked again.
                if change == watch::Change::Directories {
                    tab.watched = None;
                }
                for view in self.views.values_mut().filter(|v| v.tab == Some(id)) {
                    view.tree.rescan();
                }
            }
            News::Worktree {
                client,
                dir,
                command,
            } => match dir {
                Ok(dir) => self.open(client, dir, command),
                Err(err) => match self.views.get_mut(&client) {
                    Some(view) => view.message = Some(err),
                    None => return false,
                },
            },
        }
        self.sync_all();
        true
    }

    /// The tab `name` names: its id as `%7`, its number, counted from 1,
    /// or its folder's name, if one tab has it. The client's `find` says
    /// the same of the same name.
    fn tab_named(&self, name: &str) -> Result<usize, String> {
        // `%7` is the tab with that id, which it keeps while it is open:
        // its number is one less each time a tab before it closes.
        if let Some(id) = name.strip_prefix('%') {
            return id
                .parse()
                .ok()
                .filter(|&id| self.tab(id).is_some())
                .ok_or_else(|| format!("no tab {name}"));
        }
        if let Ok(number) = name.parse::<usize>() {
            return number
                .checked_sub(1)
                .and_then(|at| self.tabs.get(at))
                .map(|tab| tab.id)
                .ok_or_else(|| format!("no tab {name}"));
        }
        let mut named = self.tabs.iter().filter(|tab| tab.name == name);
        match (named.next(), named.next()) {
            (Some(tab), None) => Ok(tab.id),
            (Some(_), Some(_)) => Err(format!("more than one tab is {name}; give its number")),
            (None, _) => Err(format!("no tab {name}")),
        }
    }

    /// `vilu tab new`: a tab in `dir`, starting `agent` if one is named, for
    /// no client in particular. Its number.
    pub fn tab_new(&mut self, agent: &str, dir: &Path) -> Result<String, String> {
        self.tab_start(agent, dir)?;
        Ok(self.tabs.len().to_string())
    }

    /// `vilu tab new`, as a newer client asks it: also with a first
    /// `prompt`, kept for the agent until it can take it, and the tab the
    /// command was run in as `parent`. Its id, as `%7`.
    ///
    /// A tab an agent opened opens none itself, and one tab has only so
    /// many open at once: an agent that starts agents that start agents
    /// would not be stopped by anyone reading along.
    pub fn tab_open(
        &mut self,
        agent: &str,
        dir: &Path,
        prompt: Option<String>,
        parent: Option<usize>,
    ) -> Result<String, String> {
        // A tab that has closed since is nobody's parent.
        let parent = parent.filter(|&id| self.tab(id).is_some());
        if let Some(id) = parent {
            if self.tab(id).is_some_and(|tab| tab.parent.is_some()) {
                return Err("a tab that an agent opened opens no tabs of its own".into());
            }
            let children = self.tabs.iter().filter(|tab| tab.parent == Some(id));
            if children.count() >= CHILDREN {
                return Err(format!(
                    "this tab has {CHILDREN} tabs open that it opened: close some first"
                ));
            }
        }
        if prompt.is_some() && agent.is_empty() {
            return Err("a prompt is for an agent: name one, as in vilu tab new Claude".into());
        }
        let id = self.tab_start(agent, dir)?;
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.parent = parent;
            tab.pending = prompt.map(|prompt| (prompt, Instant::now()));
        }
        Ok(format!("%{id}"))
    }

    /// A new tab in `dir`, starting `agent` if one is named, for no client
    /// in particular. Its id.
    fn tab_start(&mut self, agent: &str, dir: &Path) -> Result<usize, String> {
        let start = self.agent_named(agent)?;
        if !dir.is_dir() {
            return Err(format!("no such folder: {}", dir.display()));
        }
        // As big as a client's, if one is attached.
        let size = self
            .views
            .values()
            .next()
            .map_or(agent_size(Size { cols: 80, rows: 24 }, true), |view| {
                agent_size(view.size, view.side_open)
            });
        let id = self
            .spawn(dir.to_path_buf(), size)
            .map_err(|err| format!("could not start a tab: {err}"))?;
        self.begin(start);
        Ok(id)
    }

    /// `vilu tab switch`: show tab `name` in every attached client, as `gt`
    /// goes to it, and to the next client to attach. One that shows it
    /// already is left as it is. In the others the keys are vilu's there,
    /// and not the program's as after `gt`: someone typing as the tab
    /// changed under them types nothing to another agent. Each is told why
    /// it moved.
    pub fn tab_switch(&mut self, name: &str) -> Result<String, String> {
        let id = self.tab_named(name)?;
        let at = self.tabs.iter().position(|tab| tab.id == id);
        let label = self.tab(id).map(|tab| tab.name.clone()).unwrap_or_default();
        let message = format!(
            "vilu tab switch: tab {} {label}; i types to it",
            at.map_or(0, |at| at + 1)
        );
        let elsewhere: Vec<usize> = self
            .views
            .iter()
            .filter(|(_, view)| view.tab != Some(id))
            .map(|(client, _)| *client)
            .collect();
        for client in elsewhere {
            self.show_tab(client, Some(id));
            if let Some(view) = self.views.get_mut(&client) {
                view.mode = Mode::Normal;
                view.message = Some(message.clone());
            }
            self.read_terminal(client);
        }
        self.recent = Some(id);
        Ok(String::new())
    }

    /// `vilu tab close`: as `:q` on the tab, or `:q!` with `force`. The
    /// last tab closed leaves the server, and its clients on the start
    /// screen.
    pub fn tab_close(&mut self, name: &str, force: bool) -> Result<String, String> {
        let id = self.tab_named(name)?;
        let busy = self.tab(id).is_some_and(|tab| tab.terminal.busy());
        if busy && !force {
            return Err(format!("tab {name} is still running; -f stops it"));
        }
        self.close(id);
        Ok(String::new())
    }

    /// `vilu tab send`: type `text` to tab `name`'s program and press Enter,
    /// as a prompt of the config's is. Not while its agent is at work: the
    /// text would land in the middle of it. Nor while it waits for you. Its
    /// agent is at work from now, so that waiting for it waits for this.
    pub fn send_to(&mut self, name: &str, text: &str) -> Result<String, String> {
        let id = self.tab_named(name)?;
        let tab = self.tab(id).ok_or("no such tab")?;
        if tab.state == Some(State::Working) || tab.pending.is_some() {
            return Err(format!("tab {name} is working; vilu tab wait {name} first"));
        }
        // What is typed would be taken for the answer, as from the diff.
        if tab.state == Some(State::Waiting) {
            return Err(format!(
                "tab {name} {WAITS}: it asks them something, and nothing is typed there"
            ));
        }
        tab.terminal.paste(text);
        tab.terminal.key(KeyEvent::from(KeyCode::Enter));
        // With its agent gone, this went to the shell: no agent is at work.
        if tab.hooked && !tab.gone {
            self.set_state(id, State::Working, None);
        }
        Ok(String::new())
    }

    /// `vilu tab wait`: what tab `name`'s agent is doing, then a tab, then
    /// what it said. Only an agent whose hooks speak can be waited on.
    pub fn tab_state(&self, name: &str) -> Result<String, String> {
        let tab = self.tab(self.tab_named(name)?).ok_or("no such tab")?;
        // Its first prompt is yet to be given: at work, as far as one who
        // waits for it is concerned.
        if tab.pending.is_some() {
            return Ok("working\t".into());
        }
        if tab.died {
            return Ok(format!(
                "exited\t{}",
                tab.said.as_deref().unwrap_or_default()
            ));
        }
        let given = |at: Instant| at.elapsed() < SPEAKS_WITHIN;
        if !tab.hooked && tab.given.is_some_and(given) {
            return Ok("working\t".into());
        }
        if !tab.hooked {
            return Err(format!(
                "tab {name}'s agent has not said what it is doing; \
                 vilu hooks install claude, or codex"
            ));
        }
        let state = match tab.state {
            Some(State::Working) => "working",
            Some(State::Waiting) => "waiting",
            Some(State::Done) | None => "done",
        };
        Ok(format!(
            "{state}\t{}",
            tab.said.as_deref().unwrap_or_default()
        ))
    }

    /// `vilu tab capture`: the text on tab `name`'s screen as its program
    /// left it, without the blank lines under it; with `history`, what
    /// scrolled off the top too.
    pub fn tab_capture(&self, name: &str, history: bool) -> Result<String, String> {
        let terminal = &self
            .tab(self.tab_named(name)?)
            .ok_or("no such tab")?
            .terminal;
        let (_, _, top) = terminal.cursor();
        let first = if history { 0 } else { top };
        let mut lines: Vec<String> = (first..terminal.line_count())
            .map(|row| terminal.line_text(row))
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        Ok(lines.join("\n"))
    }

    /// The tabs whose agent is at work, by number and name, as `1 api`.
    pub fn working(&self) -> Vec<String> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| tab.state == Some(State::Working))
            .map(|(at, tab)| format!("{} {}", at + 1, tab.name))
            .collect()
    }

    /// Say `message` to everyone attached, on their command line.
    pub fn tell_all(&mut self, message: &str) {
        for view in self.views.values_mut() {
            view.message = Some(message.to_string());
        }
    }

    /// `vilu ls --json`: every tab, for a program to read. Fields are only
    /// ever added to it.
    pub fn tabs_json(&self) -> String {
        use serde_json::{Value, json};
        let path = |path: &Path| path.to_string_lossy().into_owned();
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(at, tab)| {
                let state = match tab.state {
                    _ if tab.pending.is_some() => "starting",
                    _ if tab.died => "exited",
                    Some(State::Working) => "working",
                    Some(State::Waiting) => "waiting",
                    Some(State::Done) | None if tab.hooked => "done",
                    _ => "unknown",
                };
                let git = tab.changes.git.as_ref().map(|git| {
                    let files: Vec<Value> = git
                        .files
                        .iter()
                        .map(|file| json!({"status": file.status, "path": file.path}))
                        .collect();
                    json!({
                        "root": path(&git.root),
                        "branch": git.branch,
                        "base": git.base,
                        "against": git.against,
                        "files": files,
                    })
                });
                json!({
                    "id": tab.id,
                    "number": at + 1,
                    "name": tab.name,
                    "cwd": path(&tab.cwd),
                    "agent": tab.agent,
                    "running": tab.terminal.busy(),
                    "state": state,
                    "since": tab.since.map(|since| since.elapsed().as_secs()),
                    "said": tab.said,
                    "editing": tab.changes.editing.as_deref().map(path),
                    "session": tab.session.as_ref().map(|session| &session.id),
                    "parent": tab.parent,
                    "unseen": tab.rang,
                    "shown": self.seen(tab.id),
                    "git": git,
                })
            })
            .collect();
        json!({"vilu": env!("CARGO_PKG_VERSION"), "tabs": tabs}).to_string()
    }

    /// What `vilu ls` says: the server, then a line for each tab.
    pub fn summary(&self) -> String {
        let pid = std::process::id();
        let up = self.started.elapsed().as_secs();
        let mut text = format!(
            "vilu server {pid}, up {up}s, {} client(s) attached, {} tab(s)",
            self.views.len(),
            self.tabs.len()
        );
        let agents = Agents::of(&self.tabs, None);
        for row in 1..agents.line_count() {
            text.push_str(&format!("\n {}", agents.line_text(row)));
        }
        text
    }
}

/// Put a file or diff in a client's main window with the cursor on `row`,
/// and go there to read it.
/// A diff opens where it was left, if it was the last one put away.
fn show(view: &mut View, shown: Shown, row: usize) {
    view.put_away();
    let (row, top) = match (&shown, &view.left) {
        (Shown::Diff(diff, root), Some((at, path, row, top)))
            if root == at && diff.file.path == *path =>
        {
            (*row, *top)
        }
        _ => (row, row.saturating_sub(3)),
    };
    view.shown = Some(shown);
    view.visual = None;
    view.focus = MAIN;
    view.mode = Mode::Normal;
    let window = &mut view.windows[MAIN];
    (window.row, window.col, window.top) = (row, 0, top);
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The folder `typed` names, from `here`: `~` is home, and nothing is `here`.
/// Links and `..` are resolved where the folder is there.
fn folder(here: &Path, typed: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = match (typed, home) {
        ("", _) => here.to_path_buf(),
        ("~", Some(home)) => home,
        (typed, Some(home)) if typed.starts_with("~/") => home.join(&typed[2..]),
        (typed, _) => here.join(typed),
    };
    path.canonicalize().unwrap_or(path)
}

#[cfg(test)]
mod any_keys;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::tests::fixture;
    use tokio::sync::mpsc;

    const SIZE: Size = Size {
        cols: 100,
        rows: 24,
    };

    /// An app that finds every agent's hooks installed, whatever this
    /// machine has.
    fn app() -> App {
        let (events, news) = (mpsc::unbounded_channel().0, mpsc::unbounded_channel().0);
        let mut app = App::new(("cat".into(), Vec::new()), events, news);
        app.without_hooks = |_| Vec::new();
        app
    }

    fn press(app: &mut App, client: usize, code: KeyCode, modifiers: KeyModifiers) -> Action {
        app.on_event(client, &Event::Key(KeyEvent::new(code, modifiers)))
    }

    /// Keys as typed: `^` is Ctrl-w and `\n` is Enter.
    fn keys(app: &mut App, client: usize, keys: &str) {
        for c in keys.chars() {
            let (code, mods) = match c {
                '^' => (KeyCode::Char('w'), KeyModifiers::CONTROL),
                '\n' => (KeyCode::Enter, KeyModifiers::NONE),
                c => (KeyCode::Char(c), KeyModifiers::NONE),
            };
            press(app, client, code, mods);
        }
    }

    fn command(app: &mut App, client: usize, line: &str) {
        keys(app, client, &format!(":{line}\n"));
    }

    fn view(app: &App, client: usize) -> &View {
        app.view(client).unwrap()
    }

    fn shown(app: &App, client: usize) -> Option<usize> {
        view(app, client).tab
    }

    /// An app whose first tab is in `root`.
    fn app_in(root: &Path) -> App {
        let mut app = app();
        app.attach(0, SIZE);
        command(&mut app, 0, &format!("tabnew {}", root.display()));
        app
    }

    /// A client attached, with a tab to type to: the first opens one.
    fn attach(app: &mut App, client: usize) {
        app.attach(client, SIZE);
        if app.tabs.is_empty() {
            command(app, client, "tabnew");
        }
    }

    /// The side row the cursor is on.
    fn side_row(app: &App, client: usize) -> String {
        let view = view(app, client);
        let tab = view.tab.and_then(|id| app.tab(id));
        view.buffer(tab, SIDE)
            .unwrap()
            .line_text(view.windows[SIDE].row)
    }

    #[test]
    fn the_screen_is_split_into_tabs_main_side_statusline_and_command_line() {
        let split = areas(SIZE, true);
        assert_eq!(split.tabs, Rect::new(0, 0, 68, 1));
        assert_eq!(split.main, Rect::new(0, 1, 68, 20));
        assert_eq!(split.side, Rect::new(69, 0, 31, 24));
        assert_eq!(split.list, Rect::new(70, 0, 29, 23));
        assert_eq!(split.bottom, Rect::new(0, 22, 68, 1));
        assert_eq!(split.command, Rect::new(0, 23, 68, 1));
        assert_eq!(agent_size(SIZE, true), Size { cols: 68, rows: 20 });
        // Closed, the main window has the whole width.
        assert_eq!(
            agent_size(SIZE, false),
            Size {
                cols: 100,
                rows: 20
            }
        );
        // A narrow screen has no side column.
        let narrow = areas(Size { cols: 59, rows: 24 }, true);
        assert!(narrow.side.is_empty() && narrow.main.width == 59);
    }

    #[test]
    fn the_first_client_finds_the_start_screen_and_tabnew_opens_a_tab() {
        let mut app = app();
        app.attach(0, SIZE);
        assert!(app.tabs.is_empty());
        assert_eq!(
            (view(&app, 0).tab, view(&app, 0).mode),
            (None, Mode::Normal)
        );
        command(&mut app, 0, "tabnew");
        assert_eq!(app.tabs.len(), 1);
        assert!(view(&app, 0).typing());
        assert_eq!(
            app.summary().split(", ").nth(2),
            Some("1 client(s) attached")
        );
    }

    #[test]
    fn ctrl_w_leads_to_normal_mode_or_the_other_window() {
        let mut app = app();
        attach(&mut app, 0);
        // Ctrl-w Ctrl-w goes to the other window and back, as in vim.
        keys(&mut app, 0, "^^");
        assert_eq!(
            (view(&app, 0).focus, view(&app, 0).mode),
            (SIDE, Mode::Normal)
        );
        keys(&mut app, 0, "^w");
        assert_eq!(view(&app, 0).focus, MAIN);
        keys(&mut app, 0, "i");
        keys(&mut app, 0, "^N");
        assert_eq!(view(&app, 0).mode, Mode::Normal);
        keys(&mut app, 0, "i");
        assert!(view(&app, 0).typing());
        keys(&mut app, 0, "^l");
        assert_eq!(
            (view(&app, 0).focus, view(&app, 0).mode),
            (SIDE, Mode::Normal)
        );
        keys(&mut app, 0, "^h");
        assert_eq!(view(&app, 0).focus, MAIN);
    }

    #[test]
    fn a_config_moves_the_window_key_and_changes_keys() {
        let mut app = app();
        attach(&mut app, 0);
        let config = "termwinkey = \"<C-a>\"\n[normal]\nj = \"up\"\nk = \"down\"\n\
                      \"<Space>q\" = \":tabnew\"\n\"<C-o>\" = \"\"\n";
        app.set_config(crate::config::with(config));
        // In TERMINAL mode, Ctrl-a is the window key; Ctrl-w is the program's.
        keys(&mut app, 0, "^");
        assert!(view(&app, 0).pending.is_empty() && view(&app, 0).typing());
        press(&mut app, 0, KeyCode::Char('a'), KeyModifiers::CONTROL);
        keys(&mut app, 0, "N");
        assert_eq!(view(&app, 0).mode, Mode::Normal);
        // In Normal mode Ctrl-w is Ctrl-w, as in vim.
        keys(&mut app, 0, "^l");
        assert_eq!(view(&app, 0).focus, SIDE);
        // j and k swap without going round, and keys in a row run a command.
        let row = |app: &App| view(app, 0).windows[SIDE].row;
        keys(&mut app, 0, "k");
        assert_eq!(row(&app), 1);
        keys(&mut app, 0, "j");
        assert_eq!(row(&app), 0);
        keys(&mut app, 0, " q");
        assert_eq!(app.tabs.len(), 2);
    }

    #[test]
    fn a_config_names_text_for_the_program_and_a_bad_one_is_said() {
        let mut app = app();
        attach(&mut app, 0);
        app.set_config(crate::config::with("[prompts]\nReview = \"Review it.\""));
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "Review");
        assert!(view(&app, 0).typing());
        // A config that cannot be read leaves the one there is, and says so
        // until it is mended.
        app.set_config(Err("config.toml: <F99> is not a key".into()));
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("config.toml: <F99> is not a key")
        );
        assert!(app.config.prompts.contains_key("Review"));
        app.set_config(Ok(Config::default()));
        assert_eq!(view(&app, 0).message, None);
        assert!(app.config.prompts.is_empty());
    }

    #[test]
    fn ctrl_w_arrows_move_as_h_and_l() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^");
        press(&mut app, 0, KeyCode::Right, KeyModifiers::NONE);
        assert_eq!(view(&app, 0).focus, SIDE);
        keys(&mut app, 0, "^");
        press(&mut app, 0, KeyCode::Left, KeyModifiers::NONE);
        assert_eq!(view(&app, 0).focus, MAIN);
    }

    #[test]
    fn the_command_line_takes_letters_only_and_quits_as_vim_does() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N:ta");
        press(&mut app, 0, KeyCode::Char('r'), KeyModifiers::CONTROL);
        press(&mut app, 0, KeyCode::Char('x'), KeyModifiers::ALT);
        assert_eq!(view(&app, 0).command.as_deref(), Some(":ta"));
        // As vim's: Ctrl-w takes back a word, Ctrl-u all of it.
        keys(&mut app, 0, "bnew some where");
        press(&mut app, 0, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(view(&app, 0).command.as_deref(), Some(":tabnew some "));
        press(&mut app, 0, KeyCode::Char('w'), KeyModifiers::CONTROL);
        assert_eq!(view(&app, 0).command.as_deref(), Some(":tabnew "));
        press(&mut app, 0, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(view(&app, 0).command.as_deref(), Some(":"));
        press(&mut app, 0, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(view(&app, 0).command, None);
        // :detach leaves the agents running; :q and its kin close the tab,
        // and closing the last stops the server.
        keys(&mut app, 0, ":detach");
        assert_eq!(
            press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE),
            Action::Detach
        );
        for quit in ["q!", "wq", "x"] {
            keys(&mut app, 0, "^N:tabnew\n");
            keys(&mut app, 0, &format!("^N:{quit}"));
            assert_eq!(
                press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE),
                Action::Redraw
            );
            assert_eq!(app.tabs.len(), 1);
        }
        keys(&mut app, 0, "^N:x");
        assert_eq!(
            press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE),
            Action::Stop
        );
        assert!(app.tabs.is_empty());
    }

    #[test]
    fn the_side_column_starts_open_and_ctrl_w_c_closes_it() {
        let mut app = app();
        attach(&mut app, 0);
        let width = |app: &App| view(app, 0).windows[MAIN].area.width;
        assert_eq!(width(&app), 68);
        keys(&mut app, 0, "^l^c");
        assert_eq!((view(&app, 0).focus, width(&app)), (MAIN, 100));
        command(&mut app, 0, "changes");
        assert!(view(&app, 0).side_open);
    }

    #[test]
    fn tabnew_in_the_files_starts_in_the_folder_under_the_cursor() {
        let root = fixture("app-under");
        let mut app = app_in(&root);
        let to = |app: &mut App, row: &str| {
            while side_row(app, 0) != row {
                keys(app, 0, "j");
            }
        };
        // On a file, its folder, and `..` from there. Each new tab is shown,
        // with its own files.
        keys(&mut app, 0, "^l");
        to(&mut app, "a.txt");
        command(&mut app, 0, "tabnew b/d/..");
        keys(&mut app, 0, "^N^l");
        to(&mut app, "d/");
        command(&mut app, 0, "tabnew");
        let folders: Vec<_> = app.tabs.iter().map(|tab| tab.cwd.clone()).collect();
        assert_eq!(folders, [root.clone(), root.join("b"), root.join("b/d")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn enter_in_the_files_opens_folders_and_shows_files() {
        let root = fixture("app-files");
        let mut app = app_in(&root);
        keys(&mut app, 0, "^l");
        assert_eq!(side_row(&app, 0), crate::tree::title(&root));
        // Folders start open; Enter on `b` closes it.
        while side_row(&app, 0) != "b/" {
            keys(&mut app, 0, "j");
        }
        keys(&mut app, 0, "j");
        assert_eq!(side_row(&app, 0), "  d/");
        keys(&mut app, 0, "k\nj");
        assert_eq!(side_row(&app, 0), ".hidden");
        keys(&mut app, 0, "G");
        assert_eq!(side_row(&app, 0).trim(), "a.txt");
        keys(&mut app, 0, "\n");
        let view = view(&app, 0);
        assert_eq!(view.focus, MAIN);
        let Some(Shown::File(file)) = &view.shown else {
            panic!("no file shown");
        };
        assert_eq!(file.line_text(0), "hello");

        // Ctrl-o goes back to the agent; `-` lists the folder above.
        press(&mut app, 0, KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert!(app.view(0).unwrap().typing());
        keys(&mut app, 0, "^l-");
        assert_eq!(app.view(0).unwrap().tree.root, root.parent().unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn q_closes_the_side_a_file_or_the_tab_as_vim_closes_a_window() {
        let root = fixture("app-q");
        let mut app = app_in(&root);
        keys(&mut app, 0, "^lG\n");
        assert!(view(&app, 0).shown.is_some());
        command(&mut app, 0, "q");
        assert!(view(&app, 0).shown.is_none());
        keys(&mut app, 0, "^N^l");
        command(&mut app, 0, "q");
        assert!(!view(&app, 0).side_open);
        command(&mut app, 0, "tabnew");
        keys(&mut app, 0, "^N:q");
        let enter = press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!((enter, app.tabs.len()), (Action::Redraw, 1));
        keys(&mut app, 0, "^N:tabclose");
        let enter = press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!((enter, app.tabs.len()), (Action::Stop, 0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_side_column_shows_the_changes_or_the_files() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "changes");
        assert_eq!(view(&app, 0).side, Side::Changes);
        command(&mut app, 0, "files");
        assert_eq!(view(&app, 0).side, Side::Files);
    }

    #[test]
    fn git_news_fills_the_changes_and_a_diff_opens_from_them() {
        let root = fixture("app-changes");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
        };
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        git(&["init", "-q", "-b", "main"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "add", "a.txt"]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "first",
        ]);
        std::fs::write(root.join("a.txt"), "hello\nthere\n").unwrap();

        let mut app = app_in(&root);
        let id = app.tabs[0].id;
        app.on_news(News::Git {
            tab: id,
            git: git::probe(&root, None),
            diffs: Vec::new(),
        });
        keys(&mut app, 0, "^l");
        command(&mut app, 0, "changes");
        // Untracked files are listed too, by path.
        keys(&mut app, 0, "jj");
        assert_eq!(side_row(&app, 0), "M a.txt");
        keys(&mut app, 0, "\n");
        let Some(Shown::Diff(diff, _)) = &view(&app, 0).shown else {
            panic!("no diff shown");
        };
        assert_eq!(diff.file.path, "a.txt");
        // Its second row pairs `\tworld` with `there`, line 2 now.
        keys(&mut app, 0, "jjVy");
        assert_eq!(app.register, "a.txt:2 ");
        // With lines picked, `:` is about them, as in vim: what is typed
        // is said to the agent, with the lines as the diff shows them.
        keys(&mut app, 0, "ggjVj:");
        assert_eq!(view(&app, 0).command.as_deref(), Some(":'<,'>"));
        assert_eq!(
            app.remark(0, "why?").as_deref(),
            Some("a.txt:1-2\n hello\n-    world\n+there\nwhy?")
        );
        keys(&mut app, 0, "why?\n");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Said of a.txt:1-2: why?")
        );
        // The diff stays, the lines no longer picked.
        assert!(matches!(view(&app, 0).shown, Some(Shown::Diff(..))));
        assert_eq!(view(&app, 0).visual, None);
        // An agent that asks something is not typed to.
        app.set_state(id, State::Waiting, None);
        keys(&mut app, 0, "V:why?\n");
        let asking = "The agent is asking you something: Ctrl-o goes to it";
        assert_eq!(view(&app, 0).message.as_deref(), Some(asking));
        assert!(view(&app, 0).visual.is_some());
        keys(&mut app, 0, "yp");
        assert_eq!(view(&app, 0).message.as_deref(), Some(asking));
        assert!(!view(&app, 0).typing());
        app.set_state(id, State::Working, None);
        // The diff opens on its one change, so ]c goes to the next file.
        keys(&mut app, 0, "]c");
        let Some(Shown::Diff(diff, _)) = &view(&app, 0).shown else {
            panic!("no diff shown");
        };
        assert_eq!(diff.file.path, "b/c.txt");
        // Put away and opened again, a diff is where it was left.
        keys(&mut app, 0, "j");
        let place = view(&app, 0).windows[MAIN].row;
        keys(&mut app, 0, "^l\n");
        let Some(Shown::Diff(diff, _)) = &view(&app, 0).shown else {
            panic!("no diff shown");
        };
        assert_eq!(diff.file.path, "b/c.txt");
        assert_ne!(diff.first_change(), place);
        assert_eq!(view(&app, 0).windows[MAIN].row, place);
        // The last file has no other after it.
        keys(&mut app, 0, "]c]c");
        assert_eq!(view(&app, 0).message.as_deref(), Some("No more changes"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn each_client_looks_at_its_own_tab_and_side() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew");
        let [first, second] = [app.tabs[0].id, app.tabs[1].id];
        // A new client shows the tab looked at last, then goes its own way.
        app.attach(1, Size { cols: 80, rows: 20 });
        assert_eq!(shown(&app, 1), Some(second));
        keys(&mut app, 1, "^Ngt");
        assert_eq!(shown(&app, 1), Some(first));
        assert_eq!(shown(&app, 0), Some(second));
        command(&mut app, 1, "changes");
        assert_eq!(view(&app, 0).side, Side::Files);
        // What one client is typing is its own.
        keys(&mut app, 1, ":tab");
        assert_eq!(view(&app, 0).command, None);
    }

    #[test]
    fn changes_can_be_told_which_commit_to_compare_with() {
        let root = fixture("app-against");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap()
                .status;
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let mut app = app_in(&root);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "changes nowhere");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Not a commit: nowhere")
        );
        assert_eq!(app.tabs[0].against, None);
        command(&mut app, 0, "changes HEAD");
        assert_eq!(app.tabs[0].against.as_deref(), Some("HEAD"));
        assert_eq!(view(&app, 0).side, Side::Changes);
        // A branch and `...`: since this one left it, as in git diff.
        command(&mut app, 0, "changes HEAD...");
        assert_eq!(app.tabs[0].against.as_deref(), Some("HEAD..."));
        assert_eq!(view(&app, 0).message, None);
        // What it shows by itself, and by the name of what that is.
        for back in ["changes", "changes pr"] {
            command(&mut app, 0, "changes HEAD");
            command(&mut app, 0, back);
            assert_eq!(app.tabs[0].against, None);
            assert_eq!(view(&app, 0).message, None);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_bad_command_or_folder_says_so() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "nope");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("not a command: nope")
        );
        command(&mut app, 0, "tabnew /no/such/folder");
        assert_eq!(app.tabs.len(), 1);
        let message = view(&app, 0).message.as_deref().unwrap();
        assert!(message.starts_with("no such folder"));
    }

    #[test]
    fn v_y_p_puts_the_picked_lines_where_the_program_reads_them() {
        let root = fixture("app-yank");
        let mut app = app_in(&root);
        keys(&mut app, 0, "^N");
        assert_eq!(
            press(&mut app, 0, KeyCode::Char('p'), KeyModifiers::NONE),
            Action::Redraw
        );
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Nothing in register \"")
        );
        // a.txt, the last file, has two lines.
        keys(&mut app, 0, "^lG\nVj");
        assert_eq!(view(&app, 0).selection(), Some((0, 1)));
        keys(&mut app, 0, "y");
        assert_eq!(app.register, "a.txt:1-2 ");
        assert_eq!(view(&app, 0).message.as_deref(), Some("2 lines yanked"));
        assert_eq!(view(&app, 0).visual, None);
        // One line, and Esc stops picking.
        keys(&mut app, 0, "Vy");
        assert_eq!(app.register, "a.txt:2 ");
        // Said of lines in a file, the reference is enough; a prompt's
        // name stands for its text.
        app.set_config(config::with("[prompts]\nExplain = \"Explain this.\""));
        keys(&mut app, 0, "V");
        assert_eq!(app.remark(0, "why?").as_deref(), Some("a.txt:2 why?"));
        assert_eq!(
            app.remark(0, "Explain").as_deref(),
            Some("a.txt:2 Explain this.")
        );
        keys(&mut app, 0, ":Explain\n");
        assert!(matches!(view(&app, 0).shown, Some(Shown::File(_))));
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Said of a.txt:2: Explain this.")
        );
        keys(&mut app, 0, "V");
        press(&mut app, 0, KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(view(&app, 0).visual, None);
        // `p` goes back to the program, to type to it.
        keys(&mut app, 0, "p");
        assert!(view(&app, 0).typing());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn normal_mode_reads_the_terminal_from_where_its_screen_is() {
        let mut app = app();
        attach(&mut app, 0);
        // Typing: the program is live, with no buffer.
        let buffer = |app: &App| {
            let view = view(app, 0);
            view.buffer(view.tab.and_then(|id| app.tab(id)), MAIN)
                .is_some()
        };
        assert!(!buffer(&app));
        keys(&mut app, 0, "^N");
        assert!(buffer(&app));
        let (row, _, top) = app.tabs[0].terminal.cursor();
        assert_eq!(
            (
                view(&app, 0).windows[MAIN].row,
                view(&app, 0).windows[MAIN].top
            ),
            (row, top)
        );
        // Its lines can be picked; from the side it is live again.
        keys(&mut app, 0, "Vy");
        assert_eq!(view(&app, 0).message.as_deref(), Some("1 line yanked"));
        keys(&mut app, 0, "^l");
        assert!(!buffer(&app));
        keys(&mut app, 0, "^hi");
        assert!(view(&app, 0).typing());
    }

    #[test]
    fn a_search_goes_to_the_rows_that_match_and_round() {
        let root = fixture("app-search");
        let mut app = app_in(&root);
        let row = |app: &App| side_row(app, 0);
        // In the files: the root, b/, d/ (closed), c.txt, .hidden, a.txt.
        keys(&mut app, 0, "^l/txt\n");
        assert_eq!(row(&app).trim(), "c.txt");
        keys(&mut app, 0, "n");
        assert_eq!(row(&app).trim(), "a.txt");
        keys(&mut app, 0, "n");
        assert_eq!(row(&app).trim(), "c.txt");
        keys(&mut app, 0, "N");
        assert_eq!(row(&app).trim(), "a.txt");
        // Capitals must match.
        keys(&mut app, 0, "/A.TXT\n");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Pattern not found: A.TXT")
        );
        // Backspace on nothing gives a search up.
        keys(&mut app, 0, "/");
        press(&mut app, 0, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(view(&app, 0).command, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tabs_and_the_command_line_are_reached_while_typing_as_in_vim() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^:tabnew\n");
        let (first, second) = (app.tabs[0].id, app.tabs[1].id);
        assert!(view(&app, 0).typing());
        // Ctrl-w gt and gT, and the `t` is not the program's.
        keys(&mut app, 0, "^gt");
        assert_eq!(shown(&app, 0), Some(first));
        assert!(view(&app, 0).typing());
        keys(&mut app, 0, "^gT");
        assert_eq!(shown(&app, 0), Some(second));
        // With a number, the tab that has it.
        keys(&mut app, 0, "^1gt");
        assert_eq!(shown(&app, 0), Some(first));
        keys(&mut app, 0, "^2gt");
        assert_eq!(shown(&app, 0), Some(second));
        assert!(view(&app, 0).typing() && view(&app, 0).count == 0);
        // Ctrl-w : takes a command, and leaves you typing.
        keys(&mut app, 0, "^:");
        assert_eq!(view(&app, 0).command.as_deref(), Some(":"));
        keys(&mut app, 0, "tabp\n");
        assert_eq!(shown(&app, 0), Some(first));
        assert!(view(&app, 0).typing());
        keys(&mut app, 0, "^:tabn\n");
        assert_eq!(shown(&app, 0), Some(second));
        // Ctrl-\ Ctrl-n, which a terminal sends as Ctrl-4, as Ctrl-w N.
        press(&mut app, 0, KeyCode::Char('4'), KeyModifiers::CONTROL);
        assert!(view(&app, 0).typing());
        press(&mut app, 0, KeyCode::Char('n'), KeyModifiers::CONTROL);
        assert!(!view(&app, 0).typing());
        // Ctrl-\ and another key are the program's, both.
        keys(&mut app, 0, "i");
        press(&mut app, 0, KeyCode::Char('4'), KeyModifiers::CONTROL);
        keys(&mut app, 0, "x");
        assert!(view(&app, 0).typing() && view(&app, 0).pending.is_empty());
        // :tabc closes the tab, and an agent is named in small letters too.
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabc");
        assert_eq!(app.tabs.len(), 1);
        command(&mut app, 0, "tabnew claude");
        let said = view(&app, 0).message.clone().unwrap_or_default();
        assert!(!said.contains("no such folder"), "{said}");
    }

    #[test]
    fn the_keys_for_reading_move_as_in_vim() {
        let root = fixture("app-reading");
        let lines: Vec<String> = (1..=100)
            .map(|n| match n % 10 {
                0 => String::new(),
                _ => format!("    line {n} word_{}", n % 20),
            })
            .collect();
        std::fs::write(root.join("long.txt"), lines.join("\n")).unwrap();
        let mut app = app_in(&root);
        keys(&mut app, 0, "^lG\n");
        let at = |app: &App| {
            let window = view(app, 0).windows[MAIN];
            (window.row, window.col, window.top)
        };
        let height = view(&app, 0).windows[MAIN].area.height as usize;
        let ctrl = |app: &mut App, c| press(app, 0, KeyCode::Char(c), KeyModifiers::CONTROL);
        // A page down and up, less two rows.
        ctrl(&mut app, 'f');
        assert_eq!(at(&app), (height - 2, 0, height - 2));
        press(&mut app, 0, KeyCode::PageDown, KeyModifiers::NONE);
        assert_eq!(at(&app).0, 2 * (height - 2));
        ctrl(&mut app, 'b');
        press(&mut app, 0, KeyCode::PageUp, KeyModifiers::NONE);
        assert_eq!(at(&app), (0, 0, 0));
        // The window's last, first and middle rows.
        keys(&mut app, 0, "L");
        assert_eq!(at(&app).0, height - 1);
        keys(&mut app, 0, "M");
        assert_eq!(at(&app).0, (height - 1) / 2);
        keys(&mut app, 0, "H");
        assert_eq!(at(&app).0, 0);
        // The row put first, in the middle, last.
        keys(&mut app, 0, "50Gzt");
        assert_eq!(at(&app), (49, 0, 49));
        keys(&mut app, 0, "zz");
        assert_eq!(at(&app).2, 49 - (height - 1) / 2);
        keys(&mut app, 0, "zb");
        assert_eq!(at(&app).2, 50 - height);
        // To the empty rows, which are every tenth.
        keys(&mut app, 0, "gg}");
        assert_eq!(at(&app).0, 9);
        keys(&mut app, 0, "2}");
        assert_eq!(at(&app).0, 29);
        keys(&mut app, 0, "{");
        assert_eq!(at(&app).0, 19);
        // The first of a row that is not blank; Home and End.
        keys(&mut app, 0, "gg$");
        press(&mut app, 0, KeyCode::Char('^'), KeyModifiers::NONE);
        assert_eq!(at(&app).1, 4);
        press(&mut app, 0, KeyCode::End, KeyModifiers::NONE);
        assert_eq!(at(&app).1, "    line 1 word_1".len() - 1);
        press(&mut app, 0, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(at(&app).1, 0);
        // The word under the cursor, on and back; ? back, and n with it.
        // word_5 is in every twentieth row from the 5th; word_1 is a word
        // in the 21st, and only part of one in the 11th.
        keys(&mut app, 0, "5Gwww*");
        assert_eq!(app.search, "word_5");
        assert_eq!(at(&app).0, 24);
        keys(&mut app, 0, "#");
        assert_eq!(at(&app).0, 4);
        keys(&mut app, 0, "gg0www*");
        assert_eq!(at(&app).0, 20);
        keys(&mut app, 0, "?line 9\n");
        assert_eq!(at(&app).0, 8);
        keys(&mut app, 0, "n");
        assert_eq!(at(&app).0, 98);
        keys(&mut app, 0, "N2N");
        assert_eq!(at(&app).0, 91);
        // Ctrl-w c closes what is read, as :q does.
        keys(&mut app, 0, "^c");
        assert!(view(&app, 0).shown.is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn yy_yanks_the_line_and_y_alone_waits_for_it() {
        let root = fixture("app-yy");
        let lines: Vec<String> = (1..=9).map(|n| format!("line {n}")).collect();
        std::fs::write(root.join("long.txt"), lines.join("\n")).unwrap();
        let mut app = app_in(&root);
        keys(&mut app, 0, "^lG\n");
        keys(&mut app, 0, "jyy");
        assert_eq!(app.register, "long.txt:2 ");
        assert_eq!(view(&app, 0).message.as_deref(), Some("1 line yanked"));
        // With a count, that many, and the cursor stays.
        keys(&mut app, 0, "3yy");
        assert_eq!(app.register, "long.txt:2-4 ");
        assert_eq!(view(&app, 0).windows[MAIN].row, 1);
        keys(&mut app, 0, "GY");
        assert_eq!(app.register, "long.txt:9 ");
        // `y` and a key that is not `y`: nothing, as there are no operators.
        keys(&mut app, 0, "ggy");
        assert_eq!(view(&app, 0).pending.len(), 1);
        keys(&mut app, 0, "j");
        assert_eq!(app.register, "long.txt:9 ");
        assert_eq!(view(&app, 0).windows[MAIN].row, 0);
        // Picking, `y` is at once.
        keys(&mut app, 0, "Vjy");
        assert_eq!(app.register, "long.txt:1-2 ");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_vim_hands_try_first_is_bound() {
        let config = Config::default();
        let bound =
            |map: &config::Keymap, keys: &str| map.contains_key(&config::keys(keys).unwrap());
        let normal = "h j k l w b e 0 ^ $ gg G <C-d> <C-u> <C-f> <C-b> <PageDown> <PageUp> \
            <Home> <End> { } H M L zz zt zb / ? * # n N gt gT ]c [c i a I A V y yy Y p : \
            <Esc> <CR> <C-o> <C-l> <C-w>h <C-w>l <C-w>w <C-w><C-w> <C-w><C-h> <C-w><C-l> \
            <C-w>c <C-w>q <C-w>gt <C-w>gT <C-w>:";
        for keys in normal.split_whitespace() {
            assert!(bound(&config.normal, keys), "{keys} in Normal mode");
        }
        let terminal = "<C-w>N <C-\\><C-n> <C-w>gt <C-w>gT <C-w>: <C-w>h <C-w>l <C-w>w \
            <C-w><C-w> <C-w><C-h> <C-w><C-l> <C-w>.";
        for keys in terminal.split_whitespace() {
            assert!(bound(&config.terminal, keys), "{keys} in TERMINAL mode");
        }
    }

    #[test]
    fn a_tab_that_calls_out_of_sight_rings_once_and_sight_needs_the_focus() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^:tabnew\n");
        let (first, second) = (app.tabs[0].id, app.tabs[1].id);
        // Out of sight, waiting rings, and what it says after does not
        // ring again; nor does going back to work.
        app.set_state(first, State::Waiting, None);
        assert!(app.take_bell());
        app.set_state(first, State::Waiting, Some("again".into()));
        app.set_state(first, State::Working, None);
        assert!(!app.take_bell());
        // It is looked at, and left; then done out of sight rings. In
        // sight, nothing does.
        keys(&mut app, 0, "^gT^gt");
        assert!(!app.tabs[0].rang);
        app.set_state(first, State::Done, None);
        assert!(app.take_bell() && app.tabs[0].rang);
        app.set_state(second, State::Waiting, None);
        app.set_state(second, State::Done, None);
        assert!(!app.take_bell() && !app.tabs[1].rang);
        // With the terminal's focus elsewhere, the tab shown is out of
        // sight too, until the focus is back.
        app.on_event(0, &Event::FocusLost);
        app.set_state(second, State::Done, None);
        assert!(app.take_bell() && app.tabs[1].rang);
        app.on_event(0, &Event::FocusGained);
        assert!(!app.tabs[1].rang);
    }

    #[test]
    fn an_agent_without_its_hooks_is_said_to_be_where_it_is_started() {
        let mut app = app();
        app.without_hooks = |starts| {
            let claude = starts.iter().find(|(name, _)| name == "Claude");
            claude
                .map(|_| ("Claude".to_string(), "claude"))
                .into_iter()
                .collect()
        };
        app.set_config(config::with(
            "[agents]\nClaude = \"true\"\nCodex = \"true\"",
        ));
        attach(&mut app, 0);
        // Started, it is said once; another agent's start says nothing.
        keys(&mut app, 0, "^:tabnew Claude\n");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some(
                "Claude has no hooks, so its tab cannot say when it needs you: \
                 vilu hooks install claude"
            )
        );
        keys(&mut app, 0, "^:tabnew Codex\n");
        assert_eq!(view(&app, 0).message, None);
        // And in the list of agents, on its row.
        keys(&mut app, 0, "^:agents\n");
        let view = view(&app, 0);
        let list = view.buffer(None, MAIN).unwrap();
        let rows: Vec<String> = (0..list.line_count())
            .map(|row| list.line_text(row))
            .collect();
        assert!(
            rows.contains(&"   Claude  true   no hooks: vilu hooks install claude".into()),
            "{rows:?}"
        );
        assert!(rows.contains(&"   Codex   true".into()), "{rows:?}");
    }

    #[test]
    fn worktree_opens_a_tab_in_a_new_worktree_of_the_branch() {
        let root = fixture("app-worktree");
        let name = root.file_name().unwrap().to_string_lossy().into_owned();
        let beside = root.with_file_name(format!("{name}-fix-it"));
        let _ = std::fs::remove_dir_all(&beside);
        std::fs::remove_dir_all(root.join(".git")).unwrap();
        let mut app = app_in(&root);
        // The worktree is made off to the side and comes back as news.
        let (news, mut heard) = mpsc::unbounded_channel();
        app.news = news;
        let mut worktree = |app: &mut App, line: &str| {
            command(app, 0, line);
            app.on_news(heard.blocking_recv().unwrap());
        };
        keys(&mut app, 0, "^N");
        worktree(&mut app, "worktree fix/it");
        assert_eq!(
            view(&app, 0).message.as_deref(),
            Some("Not in a git repository")
        );

        for args in [
            &["init", "-q"][..],
            &["commit", "-qm", "x", "--allow-empty"],
        ] {
            let mut git = std::process::Command::new("git");
            git.arg("-C").arg(&root);
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).status().unwrap().success());
        }
        // An agent not known makes nothing.
        command(&mut app, 0, "worktree fix/it Nobody");
        assert!(
            view(&app, 0)
                .message
                .as_deref()
                .unwrap()
                .starts_with("Not an agent")
        );
        assert!(!beside.exists());
        assert!(!git::is_commit(&root, "fix/it"));
        worktree(&mut app, "worktree fix/it");
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[1].cwd, beside);
        assert!(git::is_commit(&root, "fix/it"));
        // Asked for again, it is the same folder.
        keys(&mut app, 0, "^N");
        worktree(&mut app, "worktree fix/it");
        assert_eq!(app.tabs[2].cwd, beside);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&beside).unwrap();
    }

    #[test]
    fn a_number_before_a_key_counts() {
        let root = fixture("app-count");
        let lines: Vec<String> = (1..=50).map(|n| format!("line {n}")).collect();
        std::fs::write(root.join("long.txt"), lines.join("\n")).unwrap();
        let mut app = app_in(&root);
        // long.txt is the last file.
        keys(&mut app, 0, "^lG\n");
        let row = |app: &App| view(app, 0).windows[MAIN].row;
        keys(&mut app, 0, "5j");
        assert_eq!(row(&app), 5);
        keys(&mut app, 0, "42G");
        assert_eq!(row(&app), 41);
        keys(&mut app, 0, "10gg");
        assert_eq!(row(&app), 9);
        keys(&mut app, 0, "gg");
        assert_eq!(row(&app), 0);
        command(&mut app, 0, "30");
        assert_eq!(row(&app), 29);
        // A 0 after a digit is part of the number.
        keys(&mut app, 0, "10j");
        assert_eq!(row(&app), 39);
        assert_eq!(view(&app, 0).count, 0);
        // With tabs, the one with that number.
        keys(&mut app, 0, "^o^N");
        command(&mut app, 0, "tabnew");
        keys(&mut app, 0, "^N1gt");
        assert_eq!(shown(&app, 0), Some(app.tabs[0].id));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_agent_says_what_it_is_doing_and_done_out_of_sight_marks_it() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew");
        let [first, second] = [app.tabs[0].id, app.tabs[1].id];
        let states = |app: &App| {
            let tabs = app.tabs.iter().map(|tab| (tab.state, tab.rang));
            tabs.collect::<Vec<_>>()
        };
        app.set_state(first, State::Working, None);
        app.set_state(second, State::Waiting, None);
        assert_eq!(
            states(&app),
            [(Some(State::Working), false), (Some(State::Waiting), false)]
        );
        // Done out of sight marks the tab, as the bell does; in sight, not.
        app.set_state(first, State::Done, None);
        app.set_state(second, State::Done, None);
        assert_eq!(states(&app), [(None, true), (None, false)]);
        // A key typed to an agent waiting for you is your answer.
        app.set_state(second, State::Waiting, None);
        keys(&mut app, 0, "y");
        assert_eq!(app.tabs[1].state, None);
        // A tab that is gone is told nothing.
        assert_eq!(app.set_state(99, State::Done, None), Action::Nothing);
        assert_eq!("waiting".parse(), Ok(State::Waiting));
        assert!("lost".parse::<State>().is_err());
    }

    #[test]
    fn bracket_w_goes_to_the_agent_that_needs_you_and_agents_lists_them() {
        let mut app = app();
        attach(&mut app, 0);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew");
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew");
        let [first, second, third] = [app.tabs[0].id, app.tabs[1].id, app.tabs[2].id];
        keys(&mut app, 0, "^N");
        keys(&mut app, 0, "]w");
        assert_eq!(view(&app, 0).message.as_deref(), Some("No agent needs you"));
        // From the third, round the end to the first, then on to the second.
        app.set_state(second, State::Waiting, Some("Allow Bash?".into()));
        app.set_state(first, State::Done, None);
        keys(&mut app, 0, "]w");
        assert_eq!(shown(&app, 0), Some(first));
        keys(&mut app, 0, "^N]w");
        assert_eq!(shown(&app, 0), Some(second));
        // The list: one row a tab, with what its agent does and said.
        app.set_state(third, State::Working, None);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "agents");
        let rows: Vec<String> = {
            let view = view(&app, 0);
            let buffer = view.buffer(None, MAIN).unwrap();
            (0..buffer.line_count())
                .map(|row| buffer.line_text(row))
                .collect()
        };
        assert_eq!(rows[0], "agents");
        assert!(rows[1].starts_with(" 1 ") && !rows[1].contains("waiting"));
        assert!(rows[2].contains("waiting") && rows[2].ends_with("Allow Bash?"));
        assert!(rows[3].contains("working"));
        // It opens on the tab looked at; Enter goes to the agent, to type.
        assert_eq!(view(&app, 0).windows[MAIN].row, 2);
        keys(&mut app, 0, "j\n");
        assert_eq!(shown(&app, 0), Some(third));
        assert!(view(&app, 0).typing());
        // [w goes the other way.
        keys(&mut app, 0, "^N[w");
        assert_eq!(shown(&app, 0), Some(second));
    }

    #[test]
    fn tabnew_starts_an_agent_by_name_and_agents_lists_those_installed() {
        let root = fixture("app-start");
        let mut app = app_in(&root);
        app.set_config(crate::config::with(
            "[agents]\nEcho = \"echo started\"\nCodex = \"\"",
        ));
        let message = |app: &App| view(app, 0).message.clone();
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew Echo b");
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[1].cwd, root.join("b"));
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew Codex");
        assert_eq!(
            message(&app).as_deref(),
            Some("Codex is not installed: no codex on the PATH")
        );
        command(&mut app, 0, "tabnew Nope");
        assert_eq!(
            message(&app).as_deref(),
            Some("Not an agent: Nope; :agents lists them")
        );
        command(&mut app, 0, "tabnew nope");
        assert!(message(&app).unwrap().starts_with("no such folder"));
        assert_eq!(app.tabs.len(), 2);
        // Below the tabs, the agents to start; Enter starts one.
        command(&mut app, 0, "agents");
        let rows: Vec<String> = {
            let buffer = view(&app, 0).buffer(None, MAIN).unwrap();
            (0..buffer.line_count())
                .map(|row| buffer.line_text(row))
                .collect()
        };
        let at = rows
            .iter()
            .position(|row| row.contains("echo started"))
            .unwrap();
        let heading = rows
            .iter()
            .position(|row| row == "start one: :tabnew <name>");
        assert!(heading.is_some_and(|heading| heading < at));
        assert!(!rows.iter().any(|row| row.ends_with(" codex")));
        keys(&mut app, 0, &format!("{}G\n", at + 1));
        assert_eq!(app.tabs.len(), 3);
        assert_eq!(shown(&app, 0), Some(app.tabs[2].id));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_session_is_resumed_and_kept_only_while_its_agent_runs() {
        let root = fixture("app-resume");
        let mut app = app();
        app.set_config(crate::config::with("[agents]\nClaude = \"echo\""));
        let claude = Session {
            agent: "Claude".into(),
            id: "abc-1".into(),
        };
        app.reopen(&Saved {
            tabs: vec![(root.clone(), Some(claude.clone())), (root.clone(), None)],
            shown: 0,
        });
        // Typed to resume: kept until the agent has had time to start.
        assert_eq!(app.saved().tabs[0].1, Some(claude.clone()));
        assert_eq!(app.saved().tabs[1].1, None);
        // A hook's session in a tab whose shell runs nothing is not saved:
        // that agent has ended.
        let second = app.tabs[1].id;
        app.set_session(second, claude);
        assert_eq!(app.saved().tabs[1].1, None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_tab_follows_its_agent_and_marks_what_it_edits() {
        let root = fixture("app-doing");
        let mut app = app_in(&root);
        let id = app.tabs[0].id;
        let edited = root.join("b/c.txt");
        app.set_doing(id, Some(root.join("b")), Some(edited.clone()));
        assert_eq!(app.tabs[0].cwd, root.join("b"));
        assert_eq!(app.tabs[0].changes.editing, Some(edited));
        // Done, nothing is being edited; ended, the agent's folder is not
        // the tab's: its shell, running nothing, is where it is.
        app.set_state(id, State::Done, None);
        assert_eq!(app.tabs[0].changes.editing, None);
        app.saved();
        assert_eq!(app.tabs[0].agent_cwd, None);
        // A folder that is not there is not followed.
        app.set_doing(id, Some(root.join("gone")), None);
        assert_eq!(app.tabs[0].cwd, root.join("b"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_tab_is_sent_to_and_waited_on_by_number_or_folder() {
        let root = fixture("app-send");
        let mut app = app_in(&root);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, &format!("tabnew {}", root.join("b").display()));
        let (first, second) = (app.tabs[0].id, app.tabs[1].id);
        assert_eq!(app.tab_named("2"), Ok(second));
        assert_eq!(app.tab_named("b"), Ok(second));
        assert!(app.tab_named("3").is_err() && app.tab_named("nope").is_err());
        // An agent that has not said what it does cannot be waited on.
        assert!(app.tab_state("1").unwrap_err().contains("hooks install"));
        // Just given its first prompt, it is at work until it says so; one
        // that never does is said to say nothing.
        app.tabs[0].given = Some(Instant::now());
        assert_eq!(app.tab_state("1").unwrap(), "working\t");
        app.tabs[0].given = Instant::now().checked_sub(SPEAKS_WITHIN);
        assert!(app.tab_state("1").unwrap_err().contains("hooks install"));
        app.set_state(first, State::Done, Some("All good".into()));
        assert_eq!(app.tab_state("1").unwrap(), "done\tAll good");
        // Sent to, it is at work at once; at work, it is not sent to again.
        assert!(app.send_to("1", "review it").is_ok());
        assert!(app.tab_state("1").unwrap().starts_with("working"));
        assert!(app.send_to("1", "and this").unwrap_err().contains("wait"));
        app.set_state(first, State::Waiting, Some("Allow Bash?".into()));
        assert_eq!(app.tab_state("1").unwrap(), "waiting\tAllow Bash?");
        // Opened and closed from outside, as a script would.
        app.set_config(crate::config::with("[agents]\nEcho = \"echo\""));
        assert_eq!(app.tab_new("Echo", &root.join("b/d")), Ok("3".into()));
        assert_eq!(app.tabs[2].cwd, root.join("b/d"));
        assert!(app.tab_new("Nope", &root).is_err());
        assert!(app.tab_new("", &root.join("gone")).is_err());
        assert_eq!(app.tab_close("d", false), Ok(String::new()));
        assert_eq!(app.tabs.len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn qa_closes_every_tab_and_stops() {
        let root = fixture("app-qa");
        let mut app = app_in(&root);
        command(&mut app, 0, "tabnew");
        keys(&mut app, 0, "^N:qa!");
        let enter = press(&mut app, 0, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!((enter, app.tabs.len()), (Action::Stop, 0));
        assert!(app.saved().tabs.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn help_shows_the_keys_and_q_closes_it() {
        let root = fixture("app-help");
        let mut app = app_in(&root);
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "help");
        let first = view(&app, 0).buffer(None, MAIN).unwrap().line_text(0);
        assert!(first.starts_with("vilu: a vim-inspired agent multiplexer"));
        // Lines picked in it are put as they read: there is no file.
        keys(&mut app, 0, "Vy");
        assert!(app.register.starts_with("vilu: a vim"));
        command(&mut app, 0, "q");
        assert!(view(&app, 0).shown.is_none());
        assert_eq!(app.tabs.len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tab_completes_an_agent_after_tabnew_as_vim_s_wildmenu() {
        let mut app = app();
        attach(&mut app, 0);
        app.set_config(crate::config::with(
            "[agents]\nEcho = \"echo\"\nEd = \"ed\"",
        ));
        let line = |app: &App| view(app, 0).command.clone().unwrap_or_default();
        let tab = |app: &mut App, code| press(app, 0, code, KeyModifiers::NONE);
        keys(&mut app, 0, "^N:tabnew e");
        tab(&mut app, KeyCode::Tab);
        assert_eq!(line(&app), ":tabnew Echo");
        assert_eq!(view(&app, 0).completion.as_ref().unwrap().items.len(), 2);
        tab(&mut app, KeyCode::Tab);
        assert_eq!(line(&app), ":tabnew Ed");
        tab(&mut app, KeyCode::Tab);
        assert_eq!(line(&app), ":tabnew Echo");
        tab(&mut app, KeyCode::BackTab);
        assert_eq!(line(&app), ":tabnew Ed");
        // Another key ends it, and what is typed stays.
        keys(&mut app, 0, " ");
        assert!(view(&app, 0).completion.is_none());
        assert_eq!(line(&app), ":tabnew Ed ");
        // After a branch, too; elsewhere, or with nothing that fits, Tab
        // does nothing.
        press(&mut app, 0, KeyCode::Esc, KeyModifiers::NONE);
        keys(&mut app, 0, ":worktree fix ed");
        tab(&mut app, KeyCode::Tab);
        assert_eq!(line(&app), ":worktree fix Ed");
        press(&mut app, 0, KeyCode::Esc, KeyModifiers::NONE);
        for typed in [":tabnew zz", ":files e", ":tabnew Ed src", ":zz"] {
            keys(&mut app, 0, typed);
            tab(&mut app, KeyCode::Tab);
            assert_eq!(line(&app), typed);
            press(&mut app, 0, KeyCode::Esc, KeyModifiers::NONE);
        }
    }

    #[test]
    fn a_bell_out_of_sight_marks_the_tab_until_it_is_seen() {
        let root = fixture("app-bell");
        let mut app = app_in(&root);
        let first = app.tabs[0].id;
        keys(&mut app, 0, "^N");
        command(&mut app, 0, "tabnew");
        let second = app.tabs[1].id;
        let rang = |app: &App| app.tabs.iter().map(|tab| tab.rang).collect::<Vec<_>>();
        // The tab in view rings: it is seen. The other rings: it is marked.
        app.on_term_event(second, TermEvent::Bell);
        app.on_term_event(first, TermEvent::Bell);
        assert_eq!(rang(&app), [true, false]);
        // Going to it is seeing it.
        keys(&mut app, 0, "^NgT");
        assert_eq!(rang(&app), [false, false]);
        // A file over the program hides it too, until Ctrl-o.
        keys(&mut app, 0, "^lG\n");
        app.on_term_event(first, TermEvent::Bell);
        assert_eq!(rang(&app), [true, false]);
        press(&mut app, 0, KeyCode::Char('o'), KeyModifiers::CONTROL);
        assert_eq!(rang(&app), [false, false]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_tab_whose_agent_exits_closes() {
        let mut app = app();
        attach(&mut app, 0);
        let id = app.tabs[0].id;
        // What an unknown terminal says is not taken for any tab's.
        assert_eq!(app.on_term_event(id + 7, TermEvent::Exit), Action::Nothing);
        assert_eq!(app.on_term_event(id, TermEvent::Exit), Action::Redraw);
        assert!(app.tabs.is_empty());
        let view = view(&app, 0);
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
        // As the system has it: on macOS, /tmp is /private/tmp.
        let tmp = Path::new("/tmp").canonicalize().unwrap();
        assert_eq!(folder(here, "/tmp"), tmp);
    }
}

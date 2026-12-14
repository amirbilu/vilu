use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use alacritty_terminal::{
    event::Event as TermEvent,
    term::TermMode,
    vte::ansi::{NamedColor, Rgb},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use tokio::sync::mpsc;

use crate::{
    agent::{self, Agent, Notes, Work},
    buffer::Buffer,
    changes::Changes,
    config::{Action, Bind, Config},
    diff::Diff,
    file::File,
    git::{self, Change},
    keys,
    sessions::{self, Sessions},
    shell::{Events, Shell, Size},
    state::{self, Saved, State},
    tree::Tree,
    window::{self, MAIN, Motion, SIDE, TOP, Window},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Keys go to the terminal in the focused window.
    Terminal,
    Normal,
}

/// A running session, and what is saved about it.
struct Session {
    shell: Shell,
    saved: Saved,
    /// What its agent last said it is doing. Before it has said, it is not
    /// known to be at its prompt.
    work: Option<Work>,
    /// Whether it has stopped work since the session was last looked at:
    /// done, or waiting for an answer.
    waiting: bool,
}

impl Session {
    fn new(shell: Shell, saved: Saved) -> Session {
        Session {
            shell,
            saved,
            work: None,
            waiting: false,
        }
    }

    /// Note what the agent is doing. Says whether it has just stopped work
    /// with the session out of sight, which is when to say so.
    fn hears(&mut self, work: Work, shown: bool) -> bool {
        let stopped = self.work == Some(Work::Busy) && work != Work::Busy && !shown;
        self.work = Some(work);
        self.waiting |= stopped;
        stopped
    }
}

/// What the main window shows in the session's place.
pub enum View {
    File(File),
    /// A diff, and the repository it is a diff in.
    Diff(Diff, PathBuf),
}

/// Which of its two lists the side column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Changes,
    Files,
}

pub struct App {
    /// The sessions, in tab order.
    sessions: Vec<Session>,
    /// The terminal id of the session the main window shows, or last showed.
    current: usize,
    /// The file or diff that the main window shows in the session's place.
    pub view: Option<View>,
    /// Keys that stand for other keys, and text for the agent by name.
    pub config: Config,
    /// The commit `:changes` was told to compare with, in place of where
    /// the branch left the main one; and that it has just been told.
    pub against: Option<String>,
    pub against_changed: bool,
    /// The diff last put away, by repository and path, and the cursor's row
    /// and the top row it was left at, to come back to.
    left: Option<(PathBuf, String, usize, usize)>,
    /// Set when a session out of sight stops, for the terminal's bell.
    pub bell: bool,
    /// What the agents last said of themselves, by process.
    pub notes: Notes,
    pub tree: Tree,
    /// The changes in the repository the current session is in.
    pub changes: Changes,
    /// The tab row, which `sync` keeps in step with the sessions.
    tabs: Sessions,
    pub side: Side,
    /// The main window, the side column and the tab row.
    pub windows: [Window; 3],
    /// Index of the focused window.
    pub focus: usize,
    /// Last status or error message, shown until the next key press.
    pub message: String,
    pub should_quit: bool,
    /// The keys pressed so far of a binding that takes more than one.
    pending: Vec<KeyEvent>,
    /// The number typed before a key: how many times, or which line.
    count: usize,
    /// A command or a search being typed on the bottom row, after the `:`
    /// or `/` it begins with.
    pub line: Option<String>,
    /// What was last searched for.
    search: String,
    /// The row a selection of lines in the main window began on, while
    /// one is being made with `V`. It runs from there to the cursor.
    pub visual: Option<usize>,
    /// What `y` last yanked, for `p` to put into the session.
    register: String,
    /// The directory vilu was started in. Tabs elsewhere say where they are.
    home: PathBuf,
    /// What a new session runs. Empty when the user's shell stands in for it.
    command: Vec<String>,
    /// Where terminals send their events, and the id for the next terminal.
    events: Events,
    next_terminal: usize,
}

impl App {
    /// Start with the tabs in `saved` if they were running `command`, or
    /// else with one new session of it. If the command cannot be started,
    /// the user's shell runs instead. Terminal events arrive on the returned
    /// channel, tagged with the terminal's id.
    pub fn new(
        area: Rect,
        command: &[String],
        saved: Option<State>,
    ) -> io::Result<(App, mpsc::UnboundedReceiver<(usize, TermEvent)>)> {
        let (events, receiver) = mpsc::unbounded_channel();
        let windows = initial_windows(area);
        let size = size_of(windows[MAIN].area);
        let here = std::env::current_dir().unwrap_or_default();
        let start = |terminal: usize, plan: &Saved| {
            let args = state::launch(command, plan);
            let dir = Some(plan.dir.clone());
            Shell::spawn(terminal, size, &args, dir, events.clone())
        };

        let saved = saved.filter(|saved| saved.command == command);
        let current = saved.as_ref().map_or(0, |saved| saved.current);
        let mut started = Vec::new();
        // The terminal of the session that was showing, if it reopens: the
        // ones before it that do not leave it earlier in the row.
        let (mut lost, mut showing) = (0, 0);
        let plans = saved.map(|saved| saved.sessions).unwrap_or_default();
        for (at, plan) in plans.into_iter().enumerate() {
            match start(started.len(), &plan) {
                Ok(shell) => {
                    if at == current {
                        showing = started.len();
                    }
                    started.push((shell, plan));
                }
                Err(_) => lost += 1,
            }
        }
        let mut message = match lost {
            0 => String::new(),
            1 => "1 saved session could not be reopened.".into(),
            n => format!("{n} saved sessions could not be reopened."),
        };
        let mut session_command = command.to_vec();
        if started.is_empty() {
            let plan = Saved::fresh(command, here.clone());
            match start(0, &plan) {
                Ok(shell) => started.push((shell, plan)),
                Err(err) => {
                    let shell = Shell::spawn(0, size, &[], Some(here.clone()), events.clone())?;
                    message = format!("{err}. Started your shell instead.");
                    session_command.clear();
                    started.push((shell, Saved::fresh(&[], here.clone())));
                }
            }
        }

        let mut started = started.into_iter();
        let (shell, plan) = started.next().expect("a session was started");
        let tree = Tree::new(plan.dir.clone());
        let mut app = App::assemble(shell, plan, tree, windows, events, session_command);
        app.home = here;
        for (shell, plan) in started {
            app.add_session(shell, plan);
        }
        app.show_session(showing);
        // The tree lists where the current session is now.
        if let Some(cwd) = app.shell().and_then(Shell::cwd)
            && app.tree.root != cwd
        {
            app.tree = Tree::new(cwd);
        }
        app.message = message;
        Ok((app, receiver))
    }

    /// The agent the sessions run, the program it is, and their processes:
    /// what it takes to ask what they are doing.
    pub fn agents(&self) -> Option<(Agent, String, Vec<u32>)> {
        let agent = Agent::of(&self.command)?;
        let pids = self.sessions.iter().filter_map(|session| session.shell.pid);
        Some((agent, self.command.first()?.clone(), pids.collect()))
    }

    /// The open tabs, to reopen next time. Nothing is saved when the session
    /// command could not be started and a shell stands in for it.
    pub fn state(&mut self) -> Option<State> {
        if self.command.is_empty() {
            return None;
        }
        let mut state = State {
            command: self.command.clone(),
            ..State::default()
        };
        let shown = self.view.is_none().then_some(self.current);
        for session in &mut self.sessions {
            let shown = shown == Some(session.shell.id);
            let Session { shell, saved, .. } = &mut *session;
            if shell.id == self.current {
                state.current = state.sessions.len();
            }
            match saved.id {
                // The agent may have moved on to another conversation since
                // it started. What it last said is kept, as it may no longer
                // say once it has exited.
                Some(_) => {
                    let current = shell.pid.and_then(|pid| self.notes.get(&pid));
                    if let Some((id, dir, work)) = current.cloned() {
                        (saved.id, saved.dir) = (Some(id), dir);
                        self.bell |= session.hears(work, shown);
                    }
                }
                // Anything else is reopened where it has got to.
                None => {
                    if let Some(dir) = shell.cwd() {
                        saved.dir = dir;
                    }
                }
            }
            state.sessions.push(session.saved.clone());
        }
        Some(state)
    }

    fn assemble(
        shell: Shell,
        saved: Saved,
        tree: Tree,
        windows: [Window; 3],
        events: Events,
        command: Vec<String>,
    ) -> App {
        let terminal = shell.id;
        let mut app = App {
            home: saved.dir.clone(),
            sessions: vec![Session::new(shell, saved)],
            current: terminal,
            view: None,
            config: Config::default(),
            against: None,
            against_changed: false,
            left: None,
            bell: false,
            notes: Notes::new(),
            tree,
            changes: Changes::default(),
            tabs: Sessions::default(),
            // The side column starts on the changes; the files are its other face.
            side: Side::Changes,
            windows,
            focus: MAIN,
            message: String::new(),
            should_quit: false,
            pending: Vec::new(),
            count: 0,
            line: None,
            search: String::new(),
            visual: None,
            register: String::new(),
            command,
            events,
            next_terminal: terminal + 1,
        };
        app.sync();
        app
    }

    /// Handle an event from the terminal with this id.
    pub fn on_term_event(&mut self, id: usize, event: TermEvent) {
        let Some(session) = self.session_mut(id) else {
            return;
        };
        let shell = &session.shell;
        match event {
            // The emulator's replies to queries from programs in the terminal.
            TermEvent::PtyWrite(text) => shell.write(text.into_bytes()),
            TermEvent::ColorRequest(color, format) => {
                // We don't know the host terminal's palette; report a dark theme.
                let level = if color == NamedColor::Foreground as usize {
                    0xd0
                } else {
                    0
                };
                let rgb = Rgb {
                    r: level,
                    g: level,
                    b: level,
                };
                shell.write(format(rgb).into_bytes());
            }
            TermEvent::TextAreaSizeRequest(format) => {
                shell.write(format(shell.size().window()).into_bytes());
            }
            // A session is listed under the title its program sets.
            TermEvent::Title(title) => {
                let title = title.trim();
                if !title.is_empty() {
                    session.saved.name = title.to_string();
                }
            }
            // A program that ends gives its tab back.
            TermEvent::ChildExit(_) | TermEvent::Exit => self.remove_session(id),
            _ => {}
        }
    }

    fn session(&self, terminal: usize) -> Option<&Session> {
        self.sessions.iter().find(|s| s.shell.id == terminal)
    }

    fn session_mut(&mut self, terminal: usize) -> Option<&mut Session> {
        self.sessions.iter_mut().find(|s| s.shell.id == terminal)
    }

    /// Drop a session and its tab. If it was the current one, the first of
    /// the others is. The app lives as long as it has a session.
    fn remove_session(&mut self, terminal: usize) {
        self.sessions.retain(|s| s.shell.id != terminal);
        if self.current == terminal
            && let Some(first) = self.sessions.first()
        {
            self.current = first.shell.id;
            if self.view.is_none() {
                self.reset_main(true);
            }
        }
        self.should_quit = self.sessions.is_empty();
        self.sync();
    }

    /// Start the main window afresh on something else: a session, which
    /// takes keys straight away, or a file or diff, which does not.
    fn reset_main(&mut self, insert: bool) {
        self.visual = None;
        let window = &mut self.windows[MAIN];
        window.insert = insert;
        (window.row, window.col, window.top) = (0, 0, 0);
    }

    pub fn mode(&self) -> Mode {
        if self.windows[self.focus].insert {
            Mode::Terminal
        } else {
            Mode::Normal
        }
    }

    /// Lay the windows out on a screen of this size.
    pub fn set_area(&mut self, area: Rect) {
        window::layout(area, &mut self.windows);
        let main = self.windows[MAIN];
        let current = self.current;
        if main.is_visible()
            && self.view.is_none()
            && let Some(session) = self.session_mut(current)
        {
            session.shell.resize(size_of(main.area));
        }
        if !self.windows[self.focus].is_visible() {
            self.focus = MAIN;
        }
        self.sync();
    }

    /// What a window shows. Nothing in the main window once the last
    /// session has gone.
    pub fn shown(&self, window: usize) -> Option<Buffer<'_>> {
        Some(match (window, &self.view, self.side) {
            (MAIN, Some(View::File(file)), _) => Buffer::File(file),
            (MAIN, Some(View::Diff(diff, _)), _) => Buffer::Diff(diff),
            (MAIN, None, _) => Buffer::Terminal(self.shell()?),
            (SIDE, _, Side::Changes) => Buffer::Changes(&self.changes),
            (SIDE, _, Side::Files) => Buffer::Tree(&self.tree),
            _ => Buffer::Sessions(&self.tabs),
        })
    }

    /// Change a window in the light of what it shows.
    fn with_window(&mut self, at: usize, change: impl FnOnce(&mut Window, &Buffer)) {
        let mut window = self.windows[at];
        if let Some(buffer) = self.shown(at) {
            change(&mut window, &buffer);
        }
        self.windows[at] = window;
    }

    /// Bring the tab row up to date, then every window's cursor and view in
    /// line with what it shows.
    pub fn sync(&mut self) {
        // The session in sight has been looked at.
        if self.view.is_none()
            && let Some(session) = self.session_mut(self.current)
        {
            session.waiting = false;
        }
        let row = |session: &Session| sessions::Row {
            name: label(&session.saved, &self.home),
            current: session.shell.id == self.current,
            waiting: session.waiting,
        };
        self.tabs.rows = self.sessions.iter().map(row).collect();
        // A selection lasts as long as the main window is being read.
        if self.focus != MAIN || self.windows[MAIN].insert {
            self.visual = None;
        }
        for at in [MAIN, SIDE, TOP] {
            self.with_window(at, |window, buffer| window.sync(buffer));
        }
    }

    /// The current session's terminal.
    pub fn shell(&self) -> Option<&Shell> {
        self.session(self.current).map(|session| &session.shell)
    }

    /// The shell that keys and pastes go to: the session in the main window,
    /// in Terminal mode.
    pub fn input_shell(&self) -> Option<&Shell> {
        let typing = self.focus == MAIN && self.windows[MAIN].insert;
        self.shell().filter(|_| typing && self.view.is_none())
    }

    /// Handle a key press. Returns the bytes to send to the input shell, if any.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<u8> {
        self.message.clear();
        let bytes = self.dispatch(key);
        self.sync();
        bytes
    }

    /// Take the config that was read, or say what is wrong with it and keep
    /// the one there is.
    pub fn set_config(&mut self, config: Result<Config, String>) {
        match config {
            Ok(config) => {
                self.config = config;
                // What was wrong with the config before is mended.
                if self.message.starts_with("config.toml") {
                    self.message.clear();
                }
            }
            Err(err) => self.message = err,
        }
    }

    /// The keys pressed while the one after them is awaited, to show as vim
    /// does: `^W`, `g`.
    pub fn pending_mark(&self) -> String {
        let shown = |key: &KeyEvent| match key.code {
            KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                format!("^{}", c.to_ascii_uppercase())
            }
            KeyCode::Char(c) => c.to_string(),
            _ => String::new(),
        };
        self.pending.iter().map(shown).collect()
    }

    /// Keys go to what is typed after `:` or `/`, then to the keys of the
    /// mode, and while typing, all that are not bound go to the agent.
    fn dispatch(&mut self, pressed: KeyEvent) -> Vec<u8> {
        if self.line.is_some() {
            self.on_line(pressed);
            return Vec::new();
        }
        let typing = self.input_shell().is_some();
        let key = keys::normal(pressed);
        // A number before a key; `0` alone is a key of its own.
        if let KeyCode::Char(c @ '0'..='9') = key.code
            && !typing
            && self.pending.is_empty()
            && key.modifiers.is_empty()
            && (c != '0' || self.count > 0)
        {
            self.count = self.count.saturating_mul(10) + (c as usize - '0' as usize);
            return Vec::new();
        }
        self.pending.push(key);
        let map = match typing {
            true => &self.config.agent,
            false => &self.config.normal,
        };
        if let Some(bind) = map.get(&self.pending).cloned() {
            self.pending.clear();
            let count = std::mem::take(&mut self.count);
            match bind {
                Bind::Action(action) => self.act(action, count),
                Bind::Command(text) => self.command(&text),
            }
        } else if !map.keys().any(|keys| keys.starts_with(&self.pending)) {
            // Keys that lead to nothing are dropped, but for one typed to
            // the agent, which is the agent's.
            let alone = self.pending.len() == 1;
            self.pending.clear();
            self.count = 0;
            if let Some(shell) = self.input_shell().filter(|_| alone) {
                return keys::encode(pressed, shell.mode().contains(TermMode::APP_CURSOR));
            }
        }
        Vec::new()
    }

    /// Do what a key is bound to, `count` being the number typed before it.
    fn act(&mut self, action: Action, count: usize) {
        use Action::*;
        let times = count.max(1);
        let half = (self.windows[self.focus].area.height as isize / 2).max(1);
        let in_diff = self.focus == MAIN && matches!(self.view, Some(View::Diff(..)));
        match action {
            Down | Up if self.wheel(action == Down, times) => {}
            Down => self.motion(Motion::Down(times)),
            Up => self.motion(Motion::Up(times)),
            // A diff's rows have no text for the cursor to move along; these
            // move the text instead, as in vim when lines are not wrapped.
            Left | Right | LineStart | LineEnd if in_diff => {
                let by = match action {
                    Left => -(times as isize),
                    LineStart => isize::MIN,
                    LineEnd => isize::MAX,
                    _ => times as isize,
                };
                let window = self.windows[MAIN];
                if let Some(View::Diff(diff, _)) = &mut self.view {
                    diff.slide(by, window.row, window.area.width);
                }
            }
            Left => self.motion(Motion::Left),
            Right => self.motion(Motion::Right),
            LineStart => self.motion(Motion::LineStart),
            LineEnd => self.motion(Motion::LineEnd),
            WordNext => self.motion(Motion::Word('w')),
            WordBack => self.motion(Motion::Word('b')),
            WordEnd => self.motion(Motion::Word('e')),
            Top if count == 0 => self.motion(Motion::Row(0)),
            Top | Bottom => self.go_to(count),
            HalfPageDown => self.scroll(true, half),
            HalfPageUp => self.scroll(false, half),
            NextChange => self.next_hunk(true),
            PrevChange => self.next_hunk(false),
            NextTab if count > 0 => self.go_to_session(count),
            NextTab => self.cycle_session(1),
            PrevTab => self.cycle_session(-(times as isize)),
            FocusLeft => self.focus_on(MAIN),
            FocusRight => self.focus_on(SIDE),
            LeaveTyping => self.enter_normal(),
            // Back to typing, where there is a session to type in.
            Type if self.focus == MAIN && self.visual.is_none() => match self.view {
                None => self.windows[MAIN].insert = true,
                Some(_) => self.message = "This is for reading".into(),
            },
            Type => {}
            Open => self.open_under_cursor(),
            Parent => self.tree_up(),
            // Back from the file or diff that was gone to, as from a jump
            // in vim. With none open there is nowhere to go back from.
            Back if self.view.is_some() => self.show_session(self.current),
            Back => {}
            SelectLines if self.focus == MAIN => self.toggle_visual(),
            SelectLines => {}
            Cancel => self.visual = None,
            Yank if self.visual.is_some() => self.yank(),
            Yank => {}
            Put => self.put(),
            Command => self.line = Some(":".into()),
            Search => self.line = Some("/".into()),
            SearchNext => self.find(true),
            SearchPrev => self.find(false),
        }
    }

    /// Whether the cursor is in the list of files.
    fn in_files(&self) -> bool {
        self.focus == SIDE && self.side == Side::Files
    }

    /// Act on the row under the cursor: a directory opens or closes, a file
    /// is shown, a change shows its diff.
    fn open_under_cursor(&mut self) {
        let row = self.windows[self.focus].row;
        let opened = match self.focus {
            SIDE if self.in_files() => {
                let Some(entry) = self.tree.entry(row) else {
                    return;
                };
                let (path, is_dir) = (entry.path.clone(), entry.is_dir);
                if is_dir {
                    self.tree.toggle(&path);
                }
                !is_dir && self.open_file(&path)
            }
            SIDE => self.show_diff(row),
            _ => false,
        };
        // What is opened is gone to, to be read, as from vim's list of files.
        if opened {
            self.focus = MAIN;
        }
    }

    /// The terminal ids of the sessions, in tab order.
    fn session_terminals(&self) -> Vec<usize> {
        self.sessions.iter().map(|s| s.shell.id).collect()
    }

    /// Show the session in the tab with this number, counted from 1.
    fn go_to_session(&mut self, number: usize) {
        if let Some(&terminal) = self.session_terminals().get(number - 1) {
            self.show_session(terminal);
        }
    }

    /// Show the session `delta` tabs along from the current one, wrapping round.
    fn cycle_session(&mut self, delta: isize) {
        let sessions = self.session_terminals();
        if let Some(at) = sessions.iter().position(|&id| id == self.current) {
            let to = (at as isize + delta).rem_euclid(sessions.len() as isize);
            self.show_session(sessions[to as usize]);
        }
    }

    /// Show the session with this terminal id in the main window and focus
    /// it. A file or diff that was there is put away.
    fn show_session(&mut self, terminal: usize) {
        if self.session(terminal).is_none() {
            return;
        }
        if self.put_away() || self.current != terminal {
            self.reset_main(true);
        }
        self.current = terminal;
        self.focus = MAIN;
    }

    /// In the files: the directory under the cursor, or the one that holds
    /// the file there.
    fn folder_under_cursor(&self) -> Option<PathBuf> {
        if self.focus != SIDE || !self.in_files() {
            return None;
        }
        match self.tree.entry(self.windows[SIDE].row) {
            Some(entry) if entry.is_dir => Some(entry.path.clone()),
            Some(entry) => entry.path.parent().map(Path::to_path_buf),
            None => Some(self.tree.root.clone()),
        }
    }

    /// Start a selection of lines at the cursor, or stop it.
    fn toggle_visual(&mut self) {
        let row = self.windows[MAIN].row;
        self.visual = match self.visual {
            Some(_) => None,
            None => Some(row),
        };
    }

    /// The first and last row of the selection in the main window.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let (from, to) = (self.visual?, self.windows[MAIN].row);
        Some((from.min(to), from.max(to)))
    }

    /// What `y` keeps for `p` to type for the agent: in a file or diff, a
    /// reference to the lines picked out, as the agent reads them; lines a
    /// diff shows the file has lost, and text in the session itself, as they
    /// are.
    pub fn selection_text(&self) -> Option<String> {
        let (first, last) = self.selection()?;
        let text = match &self.view {
            Some(View::File(file)) => self.reference(file.path(), Some((first + 1, last + 1))),
            Some(View::Diff(diff, root)) => {
                let path = root.join(&diff.file.path);
                match diff.lines_now(first, last) {
                    Some(numbers) => self.reference(&path, Some(numbers)),
                    None => {
                        let lost = diff.lines_before(first, last);
                        let lost: Vec<String> =
                            lost.iter().map(|line| format!("-{line}")).collect();
                        format!(
                            "{}\n{}\n",
                            self.reference(&path, None).trim_end(),
                            lost.join("\n")
                        )
                    }
                }
            }
            None => {
                let shell = self.shell()?;
                let picked: Vec<String> = (first..=last).map(|row| shell.line_text(row)).collect();
                match picked.len() {
                    1 => format!("{} ", picked[0]),
                    _ => format!("{}\n", picked.join("\n")),
                }
            }
        };
        Some(text)
    }

    /// How the agent is pointed at `path`, and lines of it. The path is from
    /// where the session is, when the file is under it.
    fn reference(&self, path: &Path, lines: Option<(usize, usize)>) -> String {
        let session = self.session(self.current);
        let dir =
            session.and_then(|session| session.shell.cwd().or(Some(session.saved.dir.clone())));
        let shown = dir
            .and_then(|dir| path.strip_prefix(dir).ok().map(Path::to_path_buf))
            .unwrap_or_else(|| path.to_path_buf());
        // A shell is pointed at files as the agent vilu runs by default would be.
        let agent = Agent::of(&self.command).unwrap_or(Agent::DEFAULT);
        agent.reference(&shown, lines)
    }

    /// Keep the selection for `p`, and stop selecting.
    fn yank(&mut self) {
        if let (Some((first, last)), Some(text)) = (self.selection(), self.selection_text()) {
            self.register = text;
            self.message = match last - first {
                0 => "1 line yanked".into(),
                n => format!("{} lines yanked", n + 1),
            };
        }
        self.visual = None;
    }

    /// Type what was yanked into the current session for its agent, and go
    /// back to the session to say what to do with it. Enter is left to you.
    fn put(&mut self) {
        if self.register.is_empty() {
            return self.message = "Nothing in register \"".into();
        }
        self.show_session(self.current);
        self.windows[MAIN].insert = true;
        if let Some(shell) = self.shell() {
            shell.paste(&self.register);
        }
    }

    /// Half a page down or up. A program that has the whole screen keeps
    /// what is off it to itself, and is asked for that as with Page Down
    /// and Page Up.
    /// Past the first or last row of an agent that fills its screen there is
    /// nothing of ours to move to: what came before is the agent's to show,
    /// and it shows it when the wheel of a mouse is turned. Whether it was.
    fn wheel(&mut self, down: bool, times: usize) -> bool {
        let row = self.windows[MAIN].row;
        let showing = self.focus == MAIN && self.view.is_none();
        let Some(shell) = self.shell().filter(|_| showing) else {
            return false;
        };
        let mode = shell.mode();
        let listens = mode.contains(TermMode::ALT_SCREEN | TermMode::SGR_MOUSE)
            && mode.intersects(TermMode::MOUSE_MODE);
        let edge = if down { shell.line_count() - 1 } else { 0 };
        if !listens || row != edge {
            return false;
        }
        let turn = if down {
            "\x1b[<65;1;1M"
        } else {
            "\x1b[<64;1;1M"
        };
        shell.write(turn.repeat(times).into_bytes());
        true
    }

    fn scroll(&mut self, down: bool, half: isize) {
        let whole = |shell: &&Shell| shell.mode().contains(TermMode::ALT_SCREEN);
        let showing = self.focus == MAIN && self.view.is_none();
        match self.shell().filter(|_| showing).filter(whole) {
            Some(shell) => {
                let page = if down {
                    KeyCode::PageDown
                } else {
                    KeyCode::PageUp
                };
                shell.write(keys::encode(KeyEvent::from(page), false));
            }
            None => self.motion(Motion::Scroll(if down { half } else { -half })),
        }
    }

    /// Ask the current session's agent for this, as if it were typed there
    /// and entered, and go to the session to see it done.
    fn ask(&mut self, text: &str) {
        // Typed at anything but its prompt, the Enter could answer a
        // question the agent is asking, such as whether it may run a command.
        let idle = |session: &Session| session.work == Some(Work::Idle);
        if !self.session(self.current).is_some_and(idle) {
            return self.message = "The agent is not at its prompt".into();
        }
        self.show_session(self.current);
        self.windows[MAIN].insert = true;
        if let Some(shell) = self.shell() {
            shell.write(format!("{text}\r").into_bytes());
        }
    }

    /// Where `:tabnew` starts a session: in the folder under the cursor in the
    /// files, or else where the current session is.
    fn here(&self) -> PathBuf {
        let saved = self.session(self.current).map(|s| s.saved.dir.clone());
        let dir = self.folder_under_cursor();
        let dir = dir.or_else(|| self.shell().and_then(Shell::cwd)).or(saved);
        dir.unwrap_or_else(|| self.home.clone())
    }

    /// The folder `text` names, `~` being the home folder, and a relative
    /// path being from where `:tabnew` would start.
    fn folder(&self, text: &str) -> Option<PathBuf> {
        let home = env::var_os("HOME").map(PathBuf::from);
        let path = match (text.strip_prefix('~'), home) {
            (Some(rest), Some(home)) if rest.is_empty() || rest.starts_with('/') => {
                home.join(rest.trim_start_matches('/'))
            }
            _ => PathBuf::from(text),
        };
        let path = fs::canonicalize(self.here().join(path)).ok()?;
        path.is_dir().then_some(path)
    }

    fn new_session_in(&mut self, dir: PathBuf) {
        let size = size_of(self.windows[MAIN].area);
        let plan = Saved::fresh(&agent::unpicked(&self.command), dir.clone());
        let args = state::launch(&self.command, &plan);
        let events = self.events.clone();
        match Shell::spawn(self.next_terminal, size, &args, Some(dir), events) {
            Ok(shell) => self.add_session(shell, plan),
            Err(err) => self.message = err.to_string(),
        }
    }

    fn add_session(&mut self, shell: Shell, saved: Saved) {
        self.next_terminal = self.next_terminal.max(shell.id + 1);
        let terminal = shell.id;
        self.sessions.push(Session::new(shell, saved));
        self.show_session(terminal);
    }

    /// In the files: list the parent directory, with the cursor on where we were.
    fn tree_up(&mut self) {
        if self.in_files()
            && let Some(row) = self.tree.go_up()
        {
            let window = &mut self.windows[SIDE];
            (window.row, window.col) = (row, 0);
        }
    }

    /// Show the diff of the change on `row` in the main window, leaving the
    /// cursor in the list to go on to the next.
    /// Show the diff of the change on this row of the list. Whether there
    /// is one.
    fn show_diff(&mut self, row: usize) -> bool {
        let change = self.changes.git.as_ref().and_then(|git| {
            let change = self.changes.change(row)?.clone();
            Some((git.root.clone(), change, git.against.clone()))
        });
        let Some((root, file, against)) = change else {
            return false;
        };
        let diff = Diff::new(file.clone(), git::diff(&root, &file, against.as_deref()));
        // Reading starts at the first change, wherever in the file it is,
        // or where this diff was left when it was last put away.
        let start = diff.first_change();
        let left = self
            .left
            .take()
            .filter(|left| left.0 == root && left.1 == file.path);
        self.show_view(View::Diff(diff, root), start);
        if let Some((.., row, top)) = left {
            let window = &mut self.windows[MAIN];
            (window.row, window.top) = (row, top);
        }
        true
    }

    /// Take the file or diff out of the main window, keeping a diff's place.
    /// Says whether there was one.
    fn put_away(&mut self) -> bool {
        let view = self.view.take();
        if let Some(View::Diff(diff, root)) = &view {
            let window = &self.windows[MAIN];
            self.left = Some((root.clone(), diff.file.path.clone(), window.row, window.top));
        }
        view.is_some()
    }

    /// Put away the file or diff being looked at, from it or from the list
    /// it was picked in; the main window goes back to the session. With
    /// nothing to put away, quit, as vim does when its last window closes:
    /// the sessions come back next time.
    fn close_view(&mut self) {
        if self.put_away() {
            self.reset_main(true);
        } else {
            self.should_quit = true;
        }
    }

    /// Go to a line by its number, or with 0 to the last. In a diff that is
    /// a line of the file as it is now.
    fn go_to(&mut self, line: usize) {
        let row = match (&self.view, self.focus) {
            _ if line == 0 => usize::MAX,
            (Some(View::Diff(diff, _)), MAIN) => diff.row_of(line),
            _ => line - 1,
        };
        self.motion(Motion::Row(row));
    }

    /// In a diff, go to the next run of changes or the last one, and past
    /// the end of the file's, to the next file's.
    fn next_hunk(&mut self, forward: bool) {
        let Some(View::Diff(diff, _)) = &self.view else {
            return;
        };
        match diff.hunk(self.windows[MAIN].row, forward) {
            Some(row) => self.with_window(MAIN, |window, buffer| {
                window.apply(Motion::Row(row), buffer);
            }),
            None => self.next_file(forward),
        }
    }

    /// Show the diff of the next file in the list of changes, or the last.
    fn next_file(&mut self, forward: bool) {
        let Some(View::Diff(diff, _)) = &self.view else {
            return;
        };
        let mut rows = 1..self.changes.line_count();
        let at = rows.find(|&row| self.changes.change(row) == Some(&diff.file));
        let to = at.map(|at| if forward { at + 1 } else { at - 1 });
        match to.filter(|&to| self.changes.change(to).is_some()) {
            Some(row) => {
                self.show_diff(row);
                self.windows[SIDE].row = row;
            }
            None => self.message = "No more changes".into(),
        }
    }

    /// Keys while a command is being typed on the bottom row.
    fn on_line(&mut self, key: KeyEvent) {
        let Some(mut text) = self.line.take() else {
            return;
        };
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
            KeyCode::Backspace if text.len() > 1 => drop(text.pop()),
            KeyCode::Enter if text.starts_with(':') => return self.command(text[1..].trim()),
            // With nothing typed, the last search again.
            KeyCode::Enter => {
                if text.len() > 1 {
                    self.search = text[1..].to_string();
                }
                return self.find(true);
            }
            // Esc, or Backspace on nothing, gives up.
            KeyCode::Esc | KeyCode::Backspace => return,
            _ => {}
        }
        self.line = Some(text);
    }

    /// Go to the next row of the focused window that has what was last
    /// searched for, or the one before, round the ends. Capitals in it must
    /// match; without any, either case does.
    fn find(&mut self, forward: bool) {
        let pattern = &self.search;
        let Some(buffer) = self.shown(self.focus).filter(|_| !pattern.is_empty()) else {
            return;
        };
        let fold = !pattern.contains(char::is_uppercase);
        let (rows, row) = (buffer.line_count(), self.windows[self.focus].row);
        let found = (1..=rows).find_map(|step| {
            let at = (if forward {
                row + step
            } else {
                row + rows - step
            }) % rows;
            let text = buffer.search_text(at);
            let text = if fold { text.to_lowercase() } else { text };
            let byte = text.find(pattern.as_str())?;
            Some((at, text[..byte].chars().count()))
        });
        match found {
            Some(at) => (self.windows[self.focus].row, self.windows[self.focus].col) = at,
            None => self.message = format!("Pattern not found: {pattern}"),
        }
    }

    /// Run what was typed after `:`, of the little that has a meaning here.
    fn command(&mut self, text: &str) {
        match text {
            "q" | "q!" | "wq" | "x" => self.close_view(),
            "files" => self.show_in_side(Side::Files),
            "changes" => self.compare_with(None),
            _ if text.starts_with("changes ") => {
                let name = text["changes ".len()..].trim();
                let root = self.changes.git.as_ref().map(|git| git.root.clone());
                match root.is_some_and(|root| git::is_commit(&root, name)) {
                    true => self.compare_with(Some(name.to_string())),
                    false => self.message = format!("Not a commit: {name}"),
                }
            }
            "tabnew" => self.new_session_in(self.here()),
            _ if text.starts_with("tabnew ") => {
                let name = text["tabnew ".len()..].trim();
                match self.folder(name) {
                    Some(dir) => self.new_session_in(dir),
                    None => self.message = format!("Not a folder: {name}"),
                }
            }
            _ if text.starts_with("worktree ") => {
                let branch = text["worktree ".len()..].trim();
                match git::worktree(&self.here(), branch) {
                    Ok(dir) => self.new_session_in(dir),
                    Err(err) => self.message = err,
                }
            }
            // Text for the agent that the config has a name for.
            _ if self.config.prompts.contains_key(text) => {
                let prompt = self.config.prompts[text].clone();
                self.ask(&prompt);
            }
            _ => match text.parse() {
                Ok(line) => self.go_to(line),
                Err(_) => self.message = format!("Not an editor command: {text}"),
            },
        }
    }

    /// What the diff on screen is of, to read it again: the repository, the
    /// change, the commit it is a change from, and the stamp of the lines
    /// now shown. Nothing when the session has left that repository.
    pub fn diff_shown(&self) -> Option<(PathBuf, Change, Option<String>, u64)> {
        let Some(View::Diff(diff, root)) = &self.view else {
            return None;
        };
        // Not while the session is off in another repository, where the
        // same path would be another file.
        let git = self.changes.git.as_ref().filter(|git| git.root == *root)?;
        Some((
            root.clone(),
            diff.file.clone(),
            git.against.clone(),
            diff.stamp,
        ))
    }

    /// Whether a diff was just opened and is waiting for its syntax colors.
    pub fn diff_is_plain(&self) -> bool {
        self.diff_shown().is_some_and(|(.., stamp)| stamp == 0)
    }

    /// Put a newer reading of the diff in its place, if it is of the file
    /// that is still open.
    pub fn set_diff(&mut self, new: Diff) {
        if let Some(View::Diff(diff, _)) = &mut self.view
            && diff.file == new.file
        {
            let shift = diff.shift;
            *diff = new;
            diff.shift = shift;
        }
    }

    /// Show a file's text in the main window, leaving the cursor in the
    /// tree to go on to another.
    /// Whether it could be.
    fn open_file(&mut self, path: &Path) -> bool {
        match File::open(path) {
            Ok(file) => self.show_view(View::File(file), 0),
            Err(err) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.message = format!("Cannot open {name}: {err}");
                return false;
            }
        }
        true
    }

    /// Put a file or diff in the main window with the cursor on `row`. There
    /// is one such view, which the next thing looked at takes over.
    fn show_view(&mut self, view: View, row: usize) {
        self.view = Some(view);
        self.reset_main(false);
        let window = &mut self.windows[MAIN];
        (window.row, window.top) = (row, row.saturating_sub(3));
    }

    /// Read the file on show again if it was written since.
    pub fn refresh_file(&mut self) {
        if let Some(View::File(file)) = &self.view
            && let Some(file) = file.reread()
        {
            self.view = Some(View::File(file));
        }
    }

    fn motion(&mut self, motion: Motion) {
        self.with_window(self.focus, |window, buffer| window.apply(motion, buffer));
    }

    /// Leave Terminal mode, starting the cursor where the terminal's own is.
    fn enter_normal(&mut self) {
        let Some(cursor) = self.input_shell().map(Shell::cursor) else {
            return;
        };
        let window = &mut self.windows[MAIN];
        window.insert = false;
        (window.row, window.col) = (cursor.row, cursor.col);
    }

    /// Move focus to the main window or the side column, if it is on screen.
    fn focus_on(&mut self, to: usize) {
        if self.windows[to].is_visible() {
            self.focus = to;
        }
    }

    /// Show the changes in the side column, or else the files.
    /// Show the changes since the commit with this name, or without one,
    /// since where the branch left the main one.
    fn compare_with(&mut self, against: Option<String>) {
        self.against_changed = self.against != against;
        self.against = against;
        self.show_in_side(Side::Changes);
    }

    fn show_in_side(&mut self, side: Side) {
        if self.side != side {
            self.side = side;
            let window = &mut self.windows[SIDE];
            (window.row, window.col, window.top) = (0, 0, 0);
        }
    }
}

/// The first session, focused and taking keys, beside the side column and
/// under the session tabs.
fn initial_windows(area: Rect) -> [Window; 3] {
    let mut windows = [Window::default(); 3];
    windows[MAIN].insert = true;
    window::layout(area, &mut windows);
    windows
}

/// What a tab says: the session's name, after its directory's when that is
/// not the one vilu was started in.
fn label(saved: &Saved, home: &Path) -> String {
    match saved.dir.file_name() {
        Some(dir) if saved.dir != home => format!("{}: {}", dir.to_string_lossy(), saved.name),
        _ => saved.name.clone(),
    }
}

fn size_of(area: Rect) -> Size {
    Size {
        cols: area.width.max(1),
        lines: area.height.max(1),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{git::Git, tree};
    use std::time::Duration;

    const OUTPUT_SH: &str = "$ echo hi\r\nhi\r\n$ ";

    /// An 80x5 screen: the session tabs on the top row, then four rows with a
    /// 48-column session that has printed `output` beside the sample tree.
    pub fn app(output: &str) -> App {
        let windows = initial_windows(Rect::new(0, 0, 80, 5));
        let shell = Shell::detached(size_of(windows[0].area), output);
        let plan = Saved::fresh(&[], "/srv/project".into());
        let events = mpsc::unbounded_channel().0;
        let mut app = App::assemble(
            shell,
            plan,
            tree::tests::sample(),
            windows,
            events,
            Vec::new(),
        );
        // Most tests are about the files, the side column's other face.
        app.show_in_side(Side::Files);
        app
    }

    /// Another session, on a stand-in terminal with this id.
    fn add_session(app: &mut App, id: usize) {
        let mut shell = Shell::detached(app.shell().unwrap().size(), "");
        shell.id = id;
        app.add_session(shell, Saved::fresh(&[], "/srv/project".into()));
        app.sync();
    }

    fn tabs(app: &App) -> String {
        app.tabs.line_text(0)
    }

    /// The directory of the session with this terminal id.
    fn dir_of(app: &App, terminal: usize) -> PathBuf {
        app.session(terminal).unwrap().saved.dir.clone()
    }

    /// A row of what the main window shows, and how many rows there are.
    fn main_row(app: &App, row: usize) -> (String, usize) {
        let buffer = app.shown(MAIN).unwrap();
        (buffer.line_text(row), buffer.line_count())
    }

    /// As `app`, with the tree listing the real directory `root`.
    fn app_in(root: std::path::PathBuf) -> App {
        let mut app = app("");
        app.tree = Tree::new(root);
        app
    }

    fn tree_rows(app: &App) -> Vec<String> {
        (0..app.tree.line_count())
            .map(|row| app.tree.line_text(row))
            .collect()
    }

    fn key(c: char) -> KeyEvent {
        let code = match c {
            '\n' => KeyCode::Enter,
            c => KeyCode::Char(c),
        };
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn feed(app: &mut App, keys: &str) -> Vec<u8> {
        keys.chars().flat_map(|c| app.on_key(key(c))).collect()
    }

    /// Press the escape key, then `keys`.
    fn escape(app: &mut App, keys: &str) -> Vec<u8> {
        let mut out = app.on_key(ctrl('w'));
        out.extend(feed(app, keys));
        out
    }

    /// A session of `sh`, so that starting another does not depend on the
    /// user's shell.
    fn app_running_sh(root: std::path::PathBuf) -> App {
        let mut app = app_in(root.clone());
        app.command = vec!["sh".into()];
        app.sessions[0].saved.dir = root.clone();
        app.home = root;
        app
    }

    #[test]
    fn worktree_starts_a_session_in_a_new_worktree_of_the_branch() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-worktree")).unwrap();
        let name = root.file_name().unwrap().to_string_lossy();
        let beside = root.with_file_name(format!("{name}-fix-it"));
        let _ = std::fs::remove_dir_all(&beside);
        let mut app = app_running_sh(root.clone());
        escape(&mut app, "N:worktree fix/it\n");
        assert_eq!(app.message, "Not in a git repository");

        for args in [
            &["init", "-q"][..],
            &["commit", "-qm", "x", "--allow-empty"],
        ] {
            let mut git = std::process::Command::new("git");
            git.arg("-C").arg(&root);
            git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
            assert!(git.args(args).status().unwrap().success());
        }
        feed(&mut app, ":worktree fix/it\n");
        assert_eq!(
            (app.message.as_str(), dir_of(&app, 1)),
            ("", beside.clone())
        );
        assert!(git::is_commit(&root, "fix/it"));
        // Asked for again, or from inside it, it is the same folder.
        escape(&mut app, "N:worktree fix/it\n");
        assert_eq!(dir_of(&app, 2), beside);
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&beside).unwrap();
    }

    #[test]
    fn tabnew_in_the_tree_starts_from_the_directory_under_the_cursor() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-session")).unwrap();
        let mut app = app_running_sh(root.clone());
        escape(&mut app, "l");
        // Row 1 is `b/`; a file stands for the directory that holds it.
        feed(&mut app, "j:tabnew\n");
        assert_eq!(dir_of(&app, 1), root.join("b"));
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        assert_eq!(app.shell().unwrap().cwd(), Some(root.join("b")));
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh");

        escape(&mut app, "l");
        feed(&mut app, "G:tabnew\n");
        assert_eq!(dir_of(&app, 2), root);
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh │ 3 sh");

        // From the session, in its folder or one named from there.
        escape(&mut app, "N:tabnew\n");
        assert_eq!(dir_of(&app, 3), root);
        escape(&mut app, "N:tabnew b\n");
        assert_eq!(dir_of(&app, 4), root.join("b"));
        escape(&mut app, "N:tabnew nowhere\n");
        assert_eq!(app.message, "Not a folder: nowhere");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn saved_sessions_reopen_with_the_one_that_was_showing_shown() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-restore")).unwrap();
        let command = vec!["sh".to_string()];
        let saved = |dir: PathBuf| Saved::fresh(&command, dir);
        let state = State {
            command: command.clone(),
            current: 1,
            sessions: vec![
                saved(root.join("b")),
                saved(root.clone()),
                saved(root.join("b/d")),
            ],
        };
        let (app, _events) = App::new(Rect::new(0, 0, 80, 5), &command, Some(state)).unwrap();
        assert_eq!(app.session_terminals(), [0, 1, 2]);
        assert_eq!((app.current, dir_of(&app, app.current)), (1, root.clone()));
        assert_eq!(app.shell().unwrap().cwd(), Some(root.clone()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn terminal_mode_forwards_keys_to_the_shell() {
        let mut app = app("");
        assert_eq!(feed(&mut app, "ls:q\n"), b"ls:q\r");
        assert_eq!(app.on_key(ctrl('c')), [0x03]);
        assert_eq!(app.mode(), Mode::Terminal);
        assert!(!app.should_quit);
    }

    #[test]
    fn ctrl_w_waits_and_ctrl_w_n_stops_typing_as_in_vim() {
        let mut app = app("");
        assert!(app.on_key(ctrl('w')).is_empty());
        assert_eq!(app.pending_mark(), "^W");
        // A key that means nothing after it is dropped, and typing goes on.
        assert!(feed(&mut app, ".").is_empty());
        assert_eq!(feed(&mut app, "jk:"), b"jk:");
        escape(&mut app, "N");
        assert_eq!(app.mode(), Mode::Normal);
    }

    #[test]
    fn w_b_and_e_go_by_words_as_in_vim() {
        let mut app = app("foo.bar baz\r\n\r\nqux");
        escape(&mut app, "N");
        feed(&mut app, "gg");
        let at = |app: &App| (app.windows[MAIN].row, app.windows[MAIN].col);
        let mut went = Vec::new();
        for _ in 0..5 {
            feed(&mut app, "w");
            went.push(at(&app));
        }
        assert_eq!(went, [(0, 3), (0, 4), (0, 8), (1, 0), (2, 0)]);
        feed(&mut app, "b");
        assert_eq!(at(&app), (1, 0));
        feed(&mut app, "b");
        assert_eq!(at(&app), (0, 8));
        feed(&mut app, "0e");
        assert_eq!(at(&app), (0, 2));
        feed(&mut app, "e");
        assert_eq!(at(&app), (0, 3));
    }

    #[test]
    fn unbound_key_after_the_escape_key_is_dropped() {
        let mut app = app("");
        assert!(escape(&mut app, "z").is_empty());
        assert_eq!(feed(&mut app, "z"), b"z");
    }

    #[test]
    fn normal_mode_starts_at_the_terminal_cursor_and_moves_over_scrollback() {
        // A 4-line screen that has scrolled: rows 0..=5, cursor on the last.
        let mut app = app("a\r\nb\r\nc\r\nd\r\ne\r\nlast");
        escape(&mut app, "N");
        assert_eq!(app.mode(), Mode::Normal);
        assert_eq!((app.windows[0].row, app.windows[0].col), (5, 3));
        assert_eq!(app.windows[0].top, 2);

        assert!(feed(&mut app, "kkkk").is_empty());
        assert_eq!((app.windows[0].row, app.windows[0].top), (1, 1));
        feed(&mut app, "gg");
        assert_eq!(app.windows[0].row, 0);
        feed(&mut app, "G$");
        assert_eq!((app.windows[0].row, app.windows[0].col), (5, 3));

        // Back in Terminal mode the view follows the output again.
        feed(&mut app, "ggi");
        assert_eq!(app.mode(), Mode::Terminal);
        assert_eq!(app.windows[0].top, 2);
        assert_eq!(feed(&mut app, "x"), b"x");
    }

    #[test]
    fn focus_moves_between_windows_and_remembers_each_mode() {
        let mut app = app("");
        escape(&mut app, "l");
        assert_eq!((app.focus, app.mode()), (1, Mode::Normal));

        // The same motions work in the tree; it has no insert mode.
        assert!(feed(&mut app, "jjji").is_empty());
        assert_eq!((app.windows[1].row, app.mode()), (3, Mode::Normal));
        escape(&mut app, "l");
        assert_eq!(app.focus, 1);

        // The shell was left in Terminal mode, so it is again on return.
        escape(&mut app, "h");
        assert_eq!((app.focus, app.mode()), (0, Mode::Terminal));

        escape(&mut app, "N");
        app.on_key(ctrl('w'));
        feed(&mut app, "l");
        assert_eq!(app.focus, 1);
        app.on_key(ctrl('w'));
        feed(&mut app, "h");
        assert_eq!((app.focus, app.mode()), (0, Mode::Normal));
    }

    #[test]
    fn focus_leaves_a_window_that_a_narrow_screen_hides() {
        let mut app = app("");
        escape(&mut app, "l");
        app.set_area(Rect::new(0, 0, 40, 4));
        assert_eq!(app.focus, 0);
        assert_eq!(app.shell().unwrap().size().cols, 40);
    }

    #[test]
    fn enter_toggles_directories_in_the_tree() {
        let root = tree::tests::fixture("app-toggle");
        let mut app = app_in(root.clone());
        escape(&mut app, "l");
        assert_eq!(
            tree_rows(&app)[1..],
            ["b/", "  d/", "  c.txt", ".hidden", "a.txt"]
        );

        feed(&mut app, "j\n");
        assert_eq!(tree_rows(&app)[1..], ["b/", ".hidden", "a.txt"]);
        feed(&mut app, "\nj\n");
        assert_eq!(tree_rows(&app)[3], "    deep.txt");
        assert_eq!((app.focus, app.view.is_none()), (1, true));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn enter_shows_a_file_in_the_main_window() {
        let root = tree::tests::fixture("app-open");
        let mut app = app_in(root.clone());
        escape(&mut app, "l");
        feed(&mut app, "G\n");
        // The file is in the main window, and gone to.
        assert_eq!((app.focus, app.view.is_some()), (0, true));
        assert_eq!(main_row(&app, 1).0, "    world");
        escape(&mut app, "h");
        feed(&mut app, "j$");
        assert_eq!((app.windows[0].row, app.windows[0].col), (1, 8));
        assert_eq!(app.mode(), Mode::Normal);

        // Another file takes its place, and `:q` gives the session back.
        escape(&mut app, "l");
        feed(&mut app, "k\n");
        assert_eq!((app.view.is_some(), main_row(&app, 0).1), (true, 1));
        feed(&mut app, ":q\n");
        assert!(app.view.is_none());
        escape(&mut app, "h");
        assert_eq!(app.mode(), Mode::Terminal);
        assert_eq!(feed(&mut app, "x"), b"x");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lines_yanked_in_a_file_are_put_to_the_agent_as_a_reference() {
        let root = tree::tests::fixture("app-visual");
        let mut app = app_in(root.clone());
        escape(&mut app, "l");
        feed(&mut app, "G\n");
        escape(&mut app, "h");
        // One line, then two; the file is not under the session's folder,
        // so its whole path is given.
        feed(&mut app, "V");
        let path = root.join("a.txt").display().to_string();
        assert_eq!(app.selection_text(), Some(format!("@{path}#L1 ")));
        feed(&mut app, "j");
        assert_eq!(app.selection_text(), Some(format!("@{path}#L1-2 ")));

        // `y` keeps them; `p` puts the file away and them into the session,
        // to go on typing there.
        feed(&mut app, "y");
        assert_eq!((app.message.as_str(), app.visual), ("2 lines yanked", None));
        feed(&mut app, "p");
        assert!(app.view.is_none());
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        assert_eq!(app.register, format!("@{path}#L1-2 "));

        // Esc, or the same key again, stops a selection.
        escape(&mut app, "l");
        feed(&mut app, "\n");
        escape(&mut app, "h");
        feed(&mut app, "V");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.selection(), None);
        feed(&mut app, "VV");
        assert_eq!(app.selection(), None);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn lines_picked_in_a_diff_are_where_they_are_now_or_what_was_lost() {
        let mut app = app("");
        let lines = "@@ -1,3 +1,2 @@\n same\n-gone\n+new\n-lost\n end";
        let lines: Vec<String> = lines.lines().map(String::from).collect();
        let file = Change {
            status: 'M',
            path: "src/a.rs".into(),
        };
        app.view = Some(View::Diff(Diff::new(file, lines), "/srv/project".into()));
        app.windows[MAIN].insert = false;
        // Rows: the name, same, gone|new, lost|nothing, end. Under the
        // session's folder, the path is from there.
        feed(&mut app, "jjV");
        assert_eq!(app.selection_text().as_deref(), Some("@src/a.rs#L2 "));
        feed(&mut app, "kk");
        assert_eq!(app.selection_text().as_deref(), Some("@src/a.rs#L1-2 "));
        app.visual = None;
        feed(&mut app, "jjjV");
        assert_eq!(app.selection_text().as_deref(), Some("@src/a.rs\n-lost\n"));
    }

    #[test]
    fn lines_picked_in_the_session_go_as_they_are() {
        let mut app = app(OUTPUT_SH);
        escape(&mut app, "N");
        // From the prompt up to `hi`, then to the top.
        feed(&mut app, "kV");
        assert_eq!(app.selection_text().as_deref(), Some("hi "));
        feed(&mut app, "k");
        assert_eq!(app.selection_text().as_deref(), Some("$ echo hi\nhi\n"));
        // `i` and `a` do not leave for the prompt in the middle of one.
        assert_eq!(feed(&mut app, "ia"), b"");
        assert_eq!(app.mode(), Mode::Normal);
    }

    /// A file of `line 1` to `line 100`, open in the 4-row main window with
    /// the cursor in it.
    fn reading_a_long_file(name: &str) -> (App, std::path::PathBuf) {
        let root = tree::tests::fixture(name);
        let lines: Vec<String> = (1..=100).map(|n| format!("line {n}")).collect();
        std::fs::write(root.join("z.txt"), lines.join("\n")).unwrap();
        let mut app = app_in(root.clone());
        escape(&mut app, "l");
        feed(&mut app, "G\n");
        escape(&mut app, "h");
        (app, root)
    }

    #[test]
    fn a_number_before_a_key_counts_and_the_text_scrolls() {
        let (mut app, root) = reading_a_long_file("app-count");
        let at = |app: &App| (app.windows[MAIN].row, app.windows[MAIN].top);
        feed(&mut app, "10j");
        assert_eq!(at(&app), (10, 7));
        feed(&mut app, "5G");
        assert_eq!(at(&app).0, 4);
        feed(&mut app, "3gg");
        assert_eq!(at(&app).0, 2);
        // Half a page takes the text along with the cursor.
        feed(&mut app, "gg");
        app.on_key(ctrl('d'));
        assert_eq!(at(&app), (2, 2));
        app.on_key(ctrl('u'));
        assert_eq!(at(&app), (0, 0));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_command_closes_goes_to_a_line_or_says_it_is_not_one() {
        let (mut app, root) = reading_a_long_file("app-command");
        assert_eq!(feed(&mut app, ":42\n"), b"");
        assert_eq!(app.windows[MAIN].row, 41);
        feed(&mut app, ":set nu\n");
        assert_eq!(app.message, "Not an editor command: set nu");
        // Typing to a file says why nothing happens.
        feed(&mut app, "i");
        assert!(app.message.starts_with("This is for reading"));
        // Nothing of `:q` and its Enter reaches the session.
        assert_eq!(feed(&mut app, ":q\n"), b"");
        assert!(app.view.is_none());
        assert_eq!(app.mode(), Mode::Terminal);

        // `Ctrl-o` goes back from a view too, and with none does nothing.
        escape(&mut app, "l");
        feed(&mut app, "\n");
        assert!(app.view.is_some());
        app.on_key(ctrl('o'));
        assert!(app.view.is_none());
        assert_eq!(app.mode(), Mode::Terminal);
        escape(&mut app, "N");
        app.on_key(ctrl('o'));
        assert!(!app.should_quit);

        // Esc gives a command up.
        feed(&mut app, ":qa");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.line.is_none() && !app.should_quit);
        // With nothing left to close, `:q` quits, as from vim's last window.
        feed(&mut app, ":q\n");
        assert!(app.should_quit);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_session_that_stops_out_of_sight_is_marked_until_it_is_looked_at() {
        let mut app = app("");
        add_session(&mut app, 5);
        let waiting =
            |app: &App| -> Vec<bool> { app.tabs.rows.iter().map(|r| r.waiting).collect() };
        // At work and then not, in sight and out of it.
        assert!(!app.sessions[1].hears(Work::Busy, true));
        assert!(!app.sessions[1].hears(Work::Idle, true));
        assert!(!app.sessions[0].hears(Work::Busy, false));
        assert!(app.sessions[0].hears(Work::Idle, false));
        assert!(!app.sessions[0].hears(Work::Idle, false));
        // Asking for an answer is a stop to be told of too.
        assert!(!app.sessions[0].hears(Work::Busy, false));
        assert!(app.sessions[0].hears(Work::Waiting, false));
        app.sync();
        assert_eq!(waiting(&app), [true, false]);
        escape(&mut app, "N");
        feed(&mut app, "gt");
        assert_eq!(waiting(&app), [false, false]);
    }

    #[test]
    fn commit_asks_the_agent_and_goes_to_the_session() {
        let (mut app, root) = reading_a_long_file("app-commit");
        assert!(app.view.is_some());
        // Not while the agent is at work, or has yet to say what it is doing.
        feed(&mut app, ":commit\n");
        assert_eq!(app.message, "The agent is not at its prompt");
        app.sessions[0].hears(Work::Busy, true);
        feed(&mut app, ":commit\n");
        assert!(app.view.is_some());
        // Nor while it asks something: the Enter would be its answer.
        app.sessions[0].hears(Work::Waiting, true);
        feed(&mut app, ":commit\n");
        assert!(app.view.is_some());
        app.sessions[0].hears(Work::Idle, true);
        feed(&mut app, ":commit\n");
        assert!(app.view.is_none());
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_window_key_can_be_another_and_ctrl_w_then_goes_to_the_agent() {
        let mut app = app("");
        app.config = crate::config::with("termwinkey = \"<C-a>\"").unwrap();
        // While typing, the key that was Ctrl-w is the agent's again.
        assert_eq!(app.on_key(ctrl('w')), [0x17]);
        app.on_key(ctrl('a'));
        assert_eq!(app.pending_mark(), "^A");
        feed(&mut app, "l");
        assert_eq!((app.focus, app.mode()), (SIDE, Mode::Normal));
        // In Normal mode Ctrl-w is Ctrl-w whatever the config says, as in vim.
        app.on_key(ctrl('w'));
        feed(&mut app, "h");
        assert_eq!(app.focus, MAIN);
    }

    #[test]
    fn a_config_gives_keys_takes_them_away_and_binds_commands() {
        let mut app = app("a\r\nb\r\nc");
        let config = "[normal]\nj = \"up\"\nk = \"down\"\no = \"open\"\n\"<Space>q\" = \":q\"\n\
                      G = \"\"\n[agent]\n\"<C-n>\" = \"leave_typing\"\n";
        app.config = crate::config::with(config).unwrap();
        // One key leaves typing; the rest are still the agent's.
        assert_eq!(feed(&mut app, "o"), b"o");
        assert!(app.on_key(ctrl('n')).is_empty());
        assert_eq!(app.mode(), Mode::Normal);
        // j and k change places, and a key taken away does nothing.
        let row = app.windows[MAIN].row;
        feed(&mut app, "j");
        assert_eq!(app.windows[MAIN].row, row - 1);
        feed(&mut app, "k");
        assert_eq!(app.windows[MAIN].row, row);
        feed(&mut app, "ggG");
        assert_eq!(app.windows[MAIN].row, 0);
        // Not in what is typed after `:`, where an `o` is an `o`.
        feed(&mut app, ":o");
        assert_eq!(app.line.as_deref(), Some(":o"));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        // `o` opens as Enter does: the sample tree's files are not on disk,
        // which opening one says.
        app.on_key(ctrl('w'));
        feed(&mut app, "lkko");
        assert!(app.message.starts_with("Cannot open main.rs"));
        // Keys in a row run a command; the first waits for the second.
        feed(&mut app, " ");
        assert_eq!(app.pending_mark(), " ");
        feed(&mut app, "q");
        assert!(app.should_quit);
    }

    #[test]
    fn the_config_names_text_for_the_agent_and_a_bad_one_is_said() {
        let mut app = app("");
        app.sessions[0].hears(Work::Idle, true);
        let prompts = [("review", "Review it."), ("q", "Never sent.")];
        let prompts = prompts.map(|(name, text)| (name.to_string(), text.to_string()));
        app.config.prompts.extend(prompts);
        escape(&mut app, "l");
        feed(&mut app, ":review\n");
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        // The one there is without a config, and vilu's own commands first.
        escape(&mut app, "l");
        feed(&mut app, ":commit\n");
        assert_eq!(app.focus, MAIN);
        escape(&mut app, "N");
        feed(&mut app, ":q\n");
        assert!(app.should_quit);

        // A config that cannot be read leaves the one there is.
        app.set_config(Err("config.toml: <F99> is not a key".into()));
        assert_eq!(app.message, "config.toml: <F99> is not a key");
        assert!(app.config.prompts.contains_key("review"));
        app.set_config(Ok(Config::default()));
        assert!(!app.config.prompts.contains_key("review"));
    }

    #[test]
    fn a_search_goes_to_the_rows_that_match_and_round() {
        let (mut app, root) = reading_a_long_file("app-search");
        let row = |app: &App| app.windows[app.focus].row;
        // In the file's text, on to the next and back to the one before.
        feed(&mut app, "/line 4\n");
        assert_eq!(row(&app), 3);
        feed(&mut app, "n");
        assert_eq!(row(&app), 39);
        feed(&mut app, "N");
        assert_eq!(row(&app), 3);
        feed(&mut app, "/nowhere\n");
        assert_eq!(
            (row(&app), app.message.as_str()),
            (3, "Pattern not found: nowhere")
        );
        // Backspace on nothing gives a search up, and the last one stands.
        feed(&mut app, "/");
        app.on_key(KeyEvent::from(KeyCode::Backspace));
        assert!(app.line.is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn changes_can_be_told_which_commit_to_compare_with() {
        let mut app = app("");
        app.side = Side::Files;
        // Outside a repository nothing is a commit.
        escape(&mut app, "N");
        feed(&mut app, ":changes HEAD~1\n");
        assert_eq!(app.message, "Not a commit: HEAD~1");
        assert_eq!((app.side, &app.against), (Side::Files, &None));
        app.against = Some("HEAD".into());
        feed(&mut app, ":changes\n");
        assert_eq!((app.side, &app.against), (Side::Changes, &None));
        assert!(app.against_changed);
    }

    #[test]
    fn a_diff_put_away_is_come_back_to_where_it_was_left() {
        let mut app = app("");
        let file = Change {
            status: 'M',
            path: "a.rs".into(),
        };
        app.changes.git = Some(Git {
            project: "project".into(),
            branch: "main".into(),
            root: "/srv/project".into(),
            base: None,
            against: None,
            files: vec![file.clone()],
        });
        let lines: Vec<String> = (0..9).map(|n| format!(" line {n}")).collect();
        app.view = Some(View::Diff(Diff::new(file, lines), "/srv/project".into()));
        app.windows[MAIN].insert = false;
        feed(&mut app, "5G:q\n");
        assert!(app.view.is_none());
        let left = app.left.clone().unwrap();
        assert_eq!((left.1.as_str(), left.2), ("a.rs", 5));
        // The first row of the changes is their heading.
        let _ = app.show_diff(1);
        assert_eq!(app.windows[MAIN].row, 5);
        assert!(app.left.is_none());
    }

    #[test]
    fn brackets_go_from_change_to_change_and_file_to_file() {
        let mut app = app("");
        let file = |path: &str| Change {
            status: 'M',
            path: path.into(),
        };
        app.changes.git = Some(Git {
            project: "project".into(),
            branch: "main".into(),
            root: "/srv/project".into(),
            base: None,
            against: None,
            files: vec![file("a.rs"), file("b.rs")],
        });
        let lines = "-old\n+new\n same\n same\n+more\n end";
        let lines: Vec<String> = lines.lines().map(String::from).collect();
        app.view = Some(View::Diff(
            Diff::new(file("a.rs"), lines),
            "/srv/project".into(),
        ));
        app.windows[MAIN].insert = false;
        // Rows: the name, old|new, same, same, nothing|more, end.
        let row = |app: &App| app.windows[MAIN].row;
        feed(&mut app, "]c");
        assert_eq!(row(&app), 1);
        feed(&mut app, "]c");
        assert_eq!(row(&app), 4);
        feed(&mut app, "[c");
        assert_eq!(row(&app), 1);
        // A line number is of the file as it is now.
        feed(&mut app, "4G");
        assert_eq!(row(&app), 4);

        // Past the last change is the next file, and there is none after it.
        let shown = |app: &App| match &app.view {
            Some(View::Diff(diff, _)) => diff.file.path.clone(),
            _ => String::new(),
        };
        feed(&mut app, "G]c");
        assert_eq!((shown(&app).as_str(), app.windows[SIDE].row), ("b.rs", 2));
    }

    #[test]
    fn a_file_that_cannot_be_shown_is_reported() {
        let mut app = app("");
        escape(&mut app, "l");
        // Enter on the tree's root row, and on a file that is gone, do no harm.
        feed(&mut app, "gg\nG\n");
        assert!(
            app.message.starts_with("Cannot open Cargo.toml:"),
            "{}",
            app.message
        );
        assert!(app.view.is_none());
        // The next key clears the message.
        feed(&mut app, "k");
        assert_eq!(app.message, "");
    }

    #[test]
    fn ctrl_w_waits_for_the_key_after_it_however_long() {
        let mut app = app("");
        app.on_key(ctrl('w'));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(app.pending_mark(), "^W");
        feed(&mut app, "l");
        assert_eq!((app.focus, app.pending_mark().as_str()), (1, ""));
    }

    #[test]
    fn minus_goes_up_to_the_parent_directory() {
        let root = tree::tests::fixture("app-up");
        let mut app = app_in(root.join("b"));
        escape(&mut app, "l");
        feed(&mut app, "-");
        assert_eq!(app.tree.root, root);
        assert_eq!(app.tree.line_text(app.windows[1].row), "b/");
        // Outside a tree the key does nothing.
        escape(&mut app, "h");
        escape(&mut app, "N");
        feed(&mut app, "-\n");
        assert_eq!(app.tree.root, root);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tabs_show_sessions_and_switch_between_them() {
        let mut app = app("");
        assert_eq!(tabs(&app), " 1 shell");

        add_session(&mut app, 5);
        assert_eq!(tabs(&app), " 1 shell │ 2 shell");
        assert_eq!(
            (app.focus, app.view.is_none(), app.mode()),
            (0, true, Mode::Terminal)
        );
        assert_eq!(app.shell().unwrap().id, 5);

        // A session's tab carries the title its program sets.
        app.on_term_event(5, TermEvent::Title(" fix the bug ".into()));
        app.sync();
        assert_eq!(tabs(&app), " 1 shell │ 2 fix the bug");
    }

    #[test]
    fn gt_and_gt_go_from_session_to_session_as_from_tab_to_tab() {
        let mut app = app("");
        add_session(&mut app, 5);
        add_session(&mut app, 6);
        let current = |app: &App| app.shell().unwrap().id;
        app.show_session(0);

        escape(&mut app, "N");
        feed(&mut app, "gt");
        assert_eq!((current(&app), app.mode()), (5, Mode::Terminal));
        escape(&mut app, "N");
        feed(&mut app, "gt");
        escape(&mut app, "N");
        feed(&mut app, "gt");
        assert_eq!(current(&app), 0);
        escape(&mut app, "N");
        feed(&mut app, "gT");
        assert_eq!(current(&app), 6);
        // With a count, for which tab.
        escape(&mut app, "N");
        feed(&mut app, "9gt");
        assert_eq!(current(&app), 6);
        feed(&mut app, "2gt");
        assert_eq!((current(&app), app.focus), (5, MAIN));
    }

    #[test]
    fn left_of_the_side_column_is_the_main_window_even_from_its_top_row() {
        let mut app = app("");
        app.focus = SIDE;
        assert_eq!(app.windows[SIDE].row, 0);

        escape(&mut app, "h");
        assert_eq!(app.focus, MAIN);
    }

    #[test]
    fn a_session_that_ends_leaves_the_tabs_and_the_last_one_ends_the_app() {
        let mut app = app("");
        add_session(&mut app, 5);

        app.on_term_event(5, TermEvent::Exit);
        assert_eq!(tabs(&app), " 1 shell");
        assert_eq!((app.shell().unwrap().id, app.mode()), (0, Mode::Terminal));
        // Its second exit notice, and events from unknown terminals, are ignored.
        app.on_term_event(5, TermEvent::Exit);
        app.on_term_event(7, TermEvent::Exit);
        assert!(!app.should_quit);

        app.on_term_event(0, TermEvent::Exit);
        assert!(app.should_quit);
    }

    #[test]
    fn the_side_column_shows_the_changes_or_the_files() {
        let mut app = app("");
        let shows_changes = |app: &App| app.side == Side::Changes;
        app.show_in_side(Side::Changes);
        assert!(shows_changes(&app));

        // With `:files` and `:changes`, as vim lists its own.
        escape(&mut app, "l");
        feed(&mut app, ":files\n");
        assert_eq!((shows_changes(&app), app.focus), (false, 1));
        feed(&mut app, ":changes\n");
        assert_eq!((shows_changes(&app), app.focus), (true, 1));
        assert_eq!(feed(&mut app, "j"), b"");
    }

    #[test]
    fn enter_on_a_change_shows_its_diff_and_q_puts_it_away() {
        let mut app = app("");
        let file = |status, path: &str| Change {
            status,
            path: path.into(),
        };
        app.changes.git = Some(Git {
            project: "project".into(),
            branch: "main".into(),
            root: "/srv/project".into(),
            base: None,
            against: None,
            files: vec![file('M', "a.txt"), file('?', "b.txt")],
        });
        escape(&mut app, "l");
        feed(&mut app, ":changes\njj\n");
        // The diff is in the main window, and gone to.
        assert_eq!((app.focus, app.view.is_some()), (0, true));
        assert_eq!(main_row(&app, 0).0, "? b.txt");
        assert_eq!(app.diff_shown().unwrap().1, file('?', "b.txt"));
        assert!(app.diff_is_plain());

        // Another file takes its place, and fresh lines replace old ones.
        escape(&mut app, "l");
        feed(&mut app, "k\n");
        assert_eq!(
            (app.view.is_some(), main_row(&app, 0).0),
            (true, "M a.txt".into())
        );
        app.set_diff(Diff::new(file('?', "b.txt"), vec!["+stale".into(); 5]));
        app.set_diff(Diff::new(
            file('M', "a.txt"),
            vec!["+fresh".into(), "+lines".into()],
        ));
        assert_eq!(main_row(&app, 0).1, 3);

        // A diff is not read again from another repository.
        app.changes.git.as_mut().unwrap().root = "/srv/other".into();
        assert_eq!(app.diff_shown(), None);
        app.changes.git.as_mut().unwrap().root = "/srv/project".into();
        assert!(app.diff_shown().is_some());

        feed(&mut app, ":q\n");
        assert!(app.view.is_none());
        assert_eq!(app.diff_shown(), None);
    }
    #[test]
    fn past_the_edge_of_an_agent_that_fills_its_screen_the_wheel_turns() {
        // As Claude Code starts: the other screen, and a mouse it listens to.
        let mut app =
            app("\x1b[?1049h\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006hone\r\ntwo\r\nthree");
        app.enter_normal();
        let last = app.shell().unwrap().line_count() - 1;
        app.windows[MAIN].row = 1;
        assert!(!app.wheel(false, 1) && !app.wheel(true, 1));
        app.windows[MAIN].row = 0;
        assert!(app.wheel(false, 1) && !app.wheel(true, 1));
        app.windows[MAIN].row = last;
        assert!(app.wheel(true, 1) && !app.wheel(false, 1));

        // A shell that keeps its own lines has them to move over.
        let mut plain = super::tests::app("one\r\ntwo");
        plain.enter_normal();
        plain.windows[MAIN].row = 0;
        assert!(!plain.wheel(false, 1));
    }
}

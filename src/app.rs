use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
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
    buffer::{Buffer, Kind},
    changes::Changes,
    diff::Diff,
    file::File,
    git::{self, Change, Git},
    keys,
    sessions::{self, Sessions, Tab},
    shell::{Events, Shell, Size},
    state::{self, Saved, State},
    tree::Tree,
    window::{self, Motion, Place, Window},
};

/// Pressed with Ctrl, this starts a command, as in tmux.
pub const PREFIX: char = 'b';
/// How long the prefix key waits for the key after it.
const PREFIX_WAIT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Keys go to the terminal in the focused window.
    Terminal,
    Normal,
}

/// A key that waits for the next one to complete it.
enum Pending {
    Prefix,
    G,
    CtrlW,
}

pub struct App {
    pub buffers: Vec<Buffer>,
    pub windows: Vec<Window>,
    /// Index of the focused window.
    pub focus: usize,
    /// The command line's text while it is open.
    /// When the prefix key was pressed, while the key after it is awaited.
    prefix_at: Option<Instant>,
    /// Last status or error message, shown until the next key press.
    pub message: String,
    pub should_quit: bool,
    pending: Option<Pending>,
    /// The command that opens a file for editing; the file's path is appended.
    /// Without one, files open in a read-only buffer.
    /// What a new session runs, or `None` for the user's shell, and the name
    /// its buffer starts with.
    command: Option<Vec<String>>,
    /// What is saved about each session, by terminal id.
    saved: HashMap<usize, Saved>,
    /// The terminal id of the session the main window shows, or last showed.
    current_session: usize,
    /// Where terminals send their events, and the id for the next terminal.
    events: Events,
    next_terminal: usize,
}

impl App {
    /// Start a session running `command` in the main window and list its
    /// directory. If the command cannot be started, sessions run the user's
    /// shell instead. Terminal events arrive on the returned channel, each
    /// tagged with its terminal's id.
    /// Start with the tabs in `saved` if they were running `command`, or
    /// else with one new session of it.
    pub fn new(
        area: Rect,
        command: &[String],
        saved: Option<State>,
    ) -> io::Result<(App, mpsc::UnboundedReceiver<(usize, TermEvent)>)> {
        let (events, receiver) = mpsc::unbounded_channel();
        let windows = initial_windows(area);
        let size = size_of(windows[0].area);
        let here = std::env::current_dir().unwrap_or_default();
        let start = |terminal: usize, plan: &Saved| {
            let args = state::launch(command, plan);
            let dir = Some(plan.dir.clone());
            Shell::spawn(terminal, size, Some(&args), dir, events.clone())
        };

        let saved = saved.filter(|saved| saved.command == command);
        let current = saved.as_ref().map_or(0, |saved| saved.current);
        let mut started = Vec::new();
        let mut lost = 0;
        for plan in saved.map(|saved| saved.sessions).unwrap_or_default() {
            match start(started.len(), &plan) {
                Ok(shell) => started.push((shell, plan)),
                Err(_) => lost += 1,
            }
        }
        let mut message = match lost {
            0 => String::new(),
            1 => "1 saved session could not be reopened.".into(),
            n => format!("{n} saved sessions could not be reopened."),
        };
        let mut command = Some(command.to_vec());
        if started.is_empty() {
            let plan = Saved::fresh(command.as_deref().unwrap_or_default(), here.clone());
            match start(0, &plan) {
                Ok(shell) => started.push((shell, plan)),
                Err(err) => {
                    let shell = Shell::spawn(0, size, None, None, events.clone())?;
                    message = format!("{err}. Started your shell instead.");
                    command = None;
                    started.push((shell, Saved::fresh(&[], here)));
                }
            }
        }

        let mut started = started.into_iter();
        let (shell, plan) = started.next().expect("a session was started");
        let tree = Tree::new(shell.cwd().unwrap_or_else(|| plan.dir.clone()));
        let mut app = App::assemble(shell, tree, windows, events, command);
        app.buffers[0].name = plan.name.clone();
        app.saved.insert(0, plan);
        for (shell, plan) in started {
            app.add_session(shell, plan);
        }
        let terminals = app.session_terminals();
        app.show_session(terminals[current.min(terminals.len() - 1)]);
        let cwd = app.shell().and_then(Shell::cwd);
        if let (Some(cwd), Some(tree)) = (cwd, app.tree_mut())
            && tree.root != cwd
        {
            *tree = Tree::new(cwd);
        }
        app.message = message;
        Ok((app, receiver))
    }

    /// The open tabs, to reopen next time. Nothing is saved when the session
    /// command could not be started and a shell stands in for it.
    pub fn state(&mut self) -> Option<State> {
        let command = self.command.clone()?;
        let mut state = State {
            command,
            ..State::default()
        };
        for buffer in self.buffers.iter().filter(|buffer| buffer.session) {
            let Some(shell) = buffer.shell() else {
                continue;
            };
            let Some(saved) = self.saved.get_mut(&shell.id) else {
                continue;
            };
            if shell.id == self.current_session {
                state.current = state.sessions.len();
            }
            saved.name.clone_from(&buffer.name);
            match saved.id {
                // Claude Code may have moved on to another conversation since
                // it started. What it last said is kept, as its note is gone
                // by the time it has exited.
                Some(_) => {
                    if let Some((id, dir)) = shell.pid().and_then(state::running_claude) {
                        (saved.id, saved.dir) = (Some(id), dir);
                    }
                }
                // Anything else is reopened where it has got to.
                None => {
                    if let Some(dir) = shell.cwd() {
                        saved.dir = dir;
                    }
                }
            }
            state.sessions.push(saved.clone());
        }
        Some(state)
    }

    fn assemble(
        shell: Shell,
        tree: Tree,
        windows: Vec<Window>,
        events: Events,
        command: Option<Vec<String>>,
    ) -> App {
        let program = command.as_deref().and_then(<[String]>::first);
        let session_name = program
            .and_then(|program| Path::new(program).file_name())
            .map_or("shell".into(), |name| name.to_string_lossy().into_owned());
        let mut app = App {
            buffers: vec![
                Buffer {
                    name: session_name,
                    session: true,
                    kind: Kind::Terminal(shell),
                },
                Buffer {
                    name: "tree".into(),
                    session: false,
                    kind: Kind::Tree(tree),
                },
                Buffer {
                    name: "sessions".into(),
                    session: false,
                    kind: Kind::Sessions(Sessions::default()),
                },
                Buffer {
                    name: "changes".into(),
                    session: false,
                    kind: Kind::Changes(Changes::default()),
                },
            ],
            windows,
            focus: 0,
            prefix_at: None,
            message: String::new(),
            should_quit: false,
            pending: None,
            command,
            saved: HashMap::new(),
            current_session: 0,
            events,
            next_terminal: 1,
        };
        app.sync();
        app
    }

    /// Handle an event from the terminal with this id.
    pub fn on_term_event(&mut self, id: usize, event: TermEvent) {
        let is_ours = |buffer: &Buffer| buffer.shell().is_some_and(|shell| shell.id == id);
        let Some(index) = self.buffers.iter().position(is_ours) else {
            return;
        };
        let Some(shell) = self.buffers[index].shell() else {
            return;
        };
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
            TermEvent::Title(title) if self.buffers[index].session => {
                let title = title.trim();
                if !title.is_empty() {
                    self.buffers[index].name = title.to_string();
                }
            }
            // A program that ends gives its window back. The app lives as
            // long as it has a session.
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                self.close_buffer(index);
                self.should_quit = !self.buffers.iter().any(|buffer| buffer.session);
            }
            _ => {}
        }
    }

    /// Remove a buffer. A window that showed it falls back to a session.
    fn close_buffer(&mut self, index: usize) {
        self.buffers.remove(index);
        for window in &mut self.windows {
            if window.buffer > index && window.buffer != usize::MAX {
                window.buffer -= 1;
            } else if window.buffer == index {
                // Out of range, so `show` sees a change of buffer.
                window.buffer = usize::MAX;
            }
        }
        for i in 0..self.windows.len() {
            if self.windows[i].buffer == usize::MAX {
                self.show(i, self.fallback_buffer());
            }
        }
        self.sync();
    }

    /// What a window shows when its buffer is gone: the current session if
    /// no window has it, else another session, else the first other buffer.
    fn fallback_buffer(&self) -> usize {
        let free = |&i: &usize| self.windows.iter().all(|window| window.buffer != i);
        let is_current = |&i: &usize| {
            let shell = self.buffers[i].shell();
            shell.is_some_and(|shell| shell.id == self.current_session)
        };
        let sessions = || (0..self.buffers.len()).filter(|&i| self.buffers[i].session);
        let others = || (0..self.buffers.len()).filter(|&i| self.buffers[i].shell().is_none());
        sessions()
            .filter(is_current)
            .chain(sessions())
            .find(free)
            .or_else(|| others().next())
            .unwrap_or(0)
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
        for window in &self.windows {
            if window.is_visible()
                && let Kind::Terminal(shell) = &mut self.buffers[window.buffer].kind
            {
                shell.resize(size_of(window.area));
            }
        }
        if !self.windows[self.focus].is_visible() {
            self.focus = self
                .windows
                .iter()
                .position(Window::is_visible)
                .unwrap_or(0);
        }
        self.sync();
    }

    /// Bring the session list up to date, then every window's cursor and
    /// view in line with its buffer.
    pub fn sync(&mut self) {
        let rows: Vec<sessions::Row> = self
            .buffers
            .iter()
            .filter(|buffer| buffer.session)
            .filter_map(|buffer| {
                let terminal = buffer.shell()?.id;
                Some(sessions::Row {
                    terminal,
                    name: buffer.name.clone(),
                    current: terminal == self.current_session,
                })
            })
            .collect();
        let list = self
            .buffers
            .iter_mut()
            .find_map(|buffer| match &mut buffer.kind {
                Kind::Sessions(sessions) => Some(sessions),
                _ => None,
            });
        if let Some(sessions) = list {
            sessions.rows = rows;
        }
        for window in &mut self.windows {
            window.sync(&self.buffers[window.buffer]);
        }
    }

    /// The current session's terminal, or failing that any session's.
    pub fn shell(&self) -> Option<&Shell> {
        let shells = || {
            let sessions = self.buffers.iter().filter(|buffer| buffer.session);
            sessions.filter_map(Buffer::shell)
        };
        shells()
            .find(|shell| shell.id == self.current_session)
            .or_else(|| shells().next())
    }

    /// The shell that keys and pastes go to: the focused window's, in Terminal mode.
    pub fn input_shell(&self) -> Option<&Shell> {
        let window = &self.windows[self.focus];
        (self.mode() == Mode::Terminal)
            .then(|| self.buffers[window.buffer].shell())
            .flatten()
    }

    pub fn tree_mut(&mut self) -> Option<&mut Tree> {
        self.buffers.iter_mut().find_map(Buffer::tree_mut)
    }

    /// Handle a key press. Returns the bytes to send to the input shell, if any.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<u8> {
        self.message.clear();
        let bytes = self.dispatch(key);
        self.sync();
        bytes
    }

    /// Whether the prefix key was pressed and the key after it is awaited.
    pub fn prefix_pending(&self) -> bool {
        matches!(self.pending, Some(Pending::Prefix))
    }

    /// Let go of a prefix key that nothing followed for a moment.
    pub fn expire_prefix(&mut self, now: Instant) {
        let waited = |since: Instant| now.duration_since(since) >= PREFIX_WAIT;
        if self.prefix_pending() && self.prefix_at.is_some_and(waited) {
            (self.pending, self.prefix_at) = (None, None);
        }
    }

    fn dispatch(&mut self, key: KeyEvent) -> Vec<u8> {
        if let Some(pending) = self.pending.take() {
            self.prefix_at = None;
            return self.on_pending(pending, key);
        } else if keys::is_ctrl(key, PREFIX) {
            self.pending = Some(Pending::Prefix);
            self.prefix_at = Some(Instant::now());
        } else if let Some(shell) = self.input_shell() {
            return keys::encode(key, shell.mode().contains(TermMode::APP_CURSOR));
        } else {
            self.on_normal(key);
        }
        Vec::new()
    }

    fn on_pending(&mut self, pending: Pending, key: KeyEvent) -> Vec<u8> {
        match (pending, key.code) {
            // Prefix twice sends the prefix key itself to the shell.
            (Pending::Prefix, _) if keys::is_ctrl(key, PREFIX) => {
                if let Some(shell) = self.input_shell() {
                    return keys::encode(key, shell.mode().contains(TermMode::APP_CURSOR));
                }
            }
            (Pending::Prefix, KeyCode::Char('[') | KeyCode::Esc) => self.enter_normal(),
            (Pending::Prefix | Pending::CtrlW, KeyCode::Char('h') | KeyCode::Left) => {
                self.focus_toward(Direction::Left)
            }
            (Pending::Prefix | Pending::CtrlW, KeyCode::Char('l') | KeyCode::Right) => {
                self.focus_toward(Direction::Right)
            }
            (Pending::Prefix | Pending::CtrlW, KeyCode::Char('k') | KeyCode::Up) => {
                self.focus_toward(Direction::Up)
            }
            (Pending::Prefix | Pending::CtrlW, KeyCode::Char('j') | KeyCode::Down) => {
                self.focus_toward(Direction::Down)
            }
            (Pending::Prefix, KeyCode::Char('o')) | (Pending::CtrlW, KeyCode::Char('w')) => {
                self.focus_next()
            }
            (Pending::Prefix, KeyCode::Char('c')) => self.new_session(),
            (Pending::Prefix, KeyCode::Char('t')) => self.toggle_side(),
            (Pending::Prefix, KeyCode::Char('n')) => self.cycle_session(1),
            (Pending::Prefix, KeyCode::Char('p')) => self.cycle_session(-1),
            (Pending::Prefix, KeyCode::Char(digit @ '1'..='9')) => {
                let sessions = self.session_terminals();
                if let Some(&terminal) = sessions.get(digit as usize - '1' as usize) {
                    self.show_session(terminal);
                }
            }
            (Pending::G, KeyCode::Char('g')) => self.motion(Motion::First),
            // As in tmux, an unbound key after the prefix is dropped.
            _ => {}
        }
        Vec::new()
    }

    fn on_normal(&mut self, key: KeyEvent) {
        let half_page = (self.windows[self.focus].area.height as usize / 2).max(1);
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('w') => self.pending = Some(Pending::CtrlW),
                KeyCode::Char('d') => self.motion(Motion::Down(half_page)),
                KeyCode::Char('u') => self.motion(Motion::Up(half_page)),
                _ => {}
            }
            return;
        }
        // In the session tabs, left and right go from tab to tab.
        let window = &mut self.windows[self.focus];
        if let Kind::Sessions(sessions) = &self.buffers[window.buffer].kind {
            match key.code {
                KeyCode::Char('h') | KeyCode::Left => {
                    return window.col = sessions.step(window.col, false);
                }
                KeyCode::Char('l') | KeyCode::Right => {
                    return window.col = sessions.step(window.col, true);
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => self.motion(Motion::Down(1)),
            KeyCode::Char('k') | KeyCode::Up => self.motion(Motion::Up(1)),
            KeyCode::Char('h') | KeyCode::Left => self.motion(Motion::Left),
            KeyCode::Char('l') | KeyCode::Right => self.motion(Motion::Right),
            KeyCode::Char('0') => self.motion(Motion::LineStart),
            KeyCode::Char('$') => self.motion(Motion::LineEnd),
            KeyCode::Char('G') => self.motion(Motion::Last),
            KeyCode::Char('g') => self.pending = Some(Pending::G),
            KeyCode::Char('i' | 'a') => {
                let window = &mut self.windows[self.focus];
                window.insert = self.buffers[window.buffer].shell().is_some();
            }
            KeyCode::Enter | KeyCode::Char('o') => self.open_under_cursor(),
            KeyCode::Char('q') => self.close_view(),
            KeyCode::Char('-') => self.tree_up(),
            // In the side column: the files, or the changes.
            KeyCode::Char('f') if self.windows[self.focus].place == Place::Side => {
                self.show_in_side(false)
            }
            KeyCode::Char('c') if self.windows[self.focus].place == Place::Side => {
                self.show_in_side(true)
            }
            _ => {}
        }
    }

    /// Act on what is under the cursor. In a tree: expand or collapse the
    /// directory, or open the file. In the session tabs: show the session,
    /// or start a new one.
    /// Act on the row under the cursor: a file is shown, a change shows its
    /// diff.
    fn open_under_cursor(&mut self) {
        let window = &self.windows[self.focus];
        let (row, col) = (window.row, window.col);
        match &mut self.buffers[window.buffer].kind {
            Kind::Tree(tree) => {
                let Some(entry) = tree.entry(row) else {
                    return;
                };
                let path = entry.path.clone();
                if entry.is_dir {
                    tree.toggle(&path);
                } else {
                    self.open_file(&path);
                }
            }
            Kind::Sessions(sessions) => match sessions.tab_at(col) {
                Tab::Session(terminal) => self.show_session(terminal),
                Tab::New => self.new_session(),
            },
            // A change is always shown as its diff.
            Kind::Changes(_) => self.show_diff(row),
            _ => {}
        }
    }

    /// The terminal ids of the sessions, in tab order.
    fn session_terminals(&self) -> Vec<usize> {
        let sessions = self.buffers.iter().filter(|buffer| buffer.session);
        sessions
            .filter_map(|buffer| Some(buffer.shell()?.id))
            .collect()
    }

    /// Show the session `delta` tabs along from the current one, wrapping round.
    fn cycle_session(&mut self, delta: isize) {
        let sessions = self.session_terminals();
        if let Some(at) = sessions.iter().position(|&id| id == self.current_session) {
            let to = (at as isize + delta).rem_euclid(sessions.len() as isize);
            self.show_session(sessions[to as usize]);
        }
    }

    /// Show the session with this terminal id in the main window and focus it.
    fn show_session(&mut self, terminal: usize) {
        let is_it = |buffer: &Buffer| buffer.shell().is_some_and(|shell| shell.id == terminal);
        if let Some(buffer) = self.buffers.iter().position(is_it)
            && let Some(main) = self.main_window()
        {
            self.show(main, buffer);
            self.focus = main;
        }
    }

    /// Start another session, in the directory the tree shows.
    fn new_session(&mut self) {
        let Some(main) = self.main_window() else {
            return;
        };
        let tree = self.buffers.iter().find_map(|buffer| match &buffer.kind {
            Kind::Tree(tree) => Some(tree.root.clone()),
            _ => None,
        });
        let size = size_of(self.windows[main].area);
        let dir = tree
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let plan = Saved::fresh(self.command.as_deref().unwrap_or_default(), dir.clone());
        let args = self
            .command
            .as_deref()
            .map(|command| state::launch(command, &plan));
        let events = self.events.clone();
        match Shell::spawn(self.next_terminal, size, args.as_deref(), Some(dir), events) {
            Ok(shell) => self.add_session(shell, plan),
            Err(err) => self.message = err.to_string(),
        }
    }

    fn add_session(&mut self, shell: Shell, saved: Saved) {
        self.next_terminal = self.next_terminal.max(shell.id + 1);
        let terminal = shell.id;
        self.buffers.push(Buffer {
            name: saved.name.clone(),
            session: true,
            kind: Kind::Terminal(shell),
        });
        self.saved.insert(terminal, saved);
        self.show_session(terminal);
    }

    /// The window that sessions and files open in.
    fn main_window(&self) -> Option<usize> {
        self.windows.iter().position(|w| w.place == Place::Main)
    }

    /// In a tree: list the parent directory, with the cursor on where we were.
    fn tree_up(&mut self) {
        let window = &mut self.windows[self.focus];
        if let Some(tree) = self.buffers[window.buffer].tree_mut()
            && let Some(row) = tree.go_up()
        {
            window.row = row;
            window.col = 0;
        }
    }

    /// Open a file in the main window and focus it: in the editor if there
    /// is one, otherwise in a read-only buffer.
    /// The list of changes.
    fn changes(&self) -> Option<&Changes> {
        self.buffers.iter().find_map(|buffer| match &buffer.kind {
            Kind::Changes(changes) => Some(changes),
            _ => None,
        })
    }

    fn diff_buffer(&self) -> Option<usize> {
        let is_diff = |buffer: &Buffer| matches!(buffer.kind, Kind::Diff(_));
        self.buffers.iter().position(is_diff)
    }

    /// Show the diff of the change on `row` in the main window, leaving the
    /// cursor in the list to go on to the next.
    fn show_diff(&mut self, row: usize) {
        let change = self.changes().and_then(|changes| {
            let git = changes.git.as_ref()?;
            let change = changes.change(row)?.clone();
            Some((git.root.clone(), change, git.against.clone()))
        });
        let Some((root, file, against)) = change else {
            return;
        };
        let diff = Diff::new(file.clone(), git::diff(&root, &file, against.as_deref()));
        // Reading starts at the first change, wherever in the file it is.
        let start = diff.first_change();
        self.show_view("diff", Kind::Diff(diff), start);
    }

    /// Put away the file or diff being looked at, from it or from the list
    /// it was picked in; the main window goes back to the session.
    fn close_view(&mut self) {
        let focused = &self.buffers[self.windows[self.focus].buffer].kind;
        let near = matches!(
            focused,
            Kind::Diff(_) | Kind::File(_) | Kind::Changes(_) | Kind::Tree(_)
        );
        if let (true, Some(buffer)) = (near, self.view_buffer()) {
            self.close_buffer(buffer);
        }
    }

    /// What the diff on screen is of, to read it again: the repository, the
    /// change, the commit it is a change from, and the stamp of the lines
    /// now shown.
    pub fn diff_shown(&self) -> Option<(PathBuf, Change, Option<String>, u64)> {
        let buffer = self.diff_buffer()?;
        let Kind::Diff(diff) = &self.buffers[buffer].kind else {
            return None;
        };
        let shown = |w: &Window| w.buffer == buffer && w.is_visible();
        let git = self.changes()?.git.as_ref()?;
        let shown = self.windows.iter().any(shown);
        shown.then(|| {
            let (root, against) = (git.root.clone(), git.against.clone());
            (root, diff.file.clone(), against, diff.stamp)
        })
    }

    /// Whether a diff was just opened and is waiting for its syntax colors.
    pub fn diff_is_plain(&self) -> bool {
        self.diff_shown().is_some_and(|(.., stamp)| stamp == 0)
    }

    /// Put a newer reading of the diff in its place, if it is of the file
    /// that is still open.
    pub fn set_diff(&mut self, new: Diff) {
        if let Some(buffer) = self.diff_buffer()
            && let Kind::Diff(diff) = &mut self.buffers[buffer].kind
            && diff.file == new.file
        {
            *diff = new;
            self.sync();
        }
    }

    /// Show a file's text in the main window, leaving the cursor in the
    /// tree to go on to another.
    fn open_file(&mut self, path: &Path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        match File::open(path) {
            Ok(file) => self.show_view(&name, Kind::File(file), 0),
            Err(err) => self.message = format!("Cannot open {name}: {err}"),
        }
    }

    /// The buffer for looking at a file or a diff. There is one, which the
    /// next thing looked at takes over.
    fn view_buffer(&self) -> Option<usize> {
        let is_view = |buffer: &Buffer| matches!(buffer.kind, Kind::Diff(_) | Kind::File(_));
        self.buffers.iter().position(is_view)
    }

    /// Put `kind` in the main window with the cursor on `row`.
    fn show_view(&mut self, name: &str, kind: Kind, row: usize) {
        let Some(main) = self.main_window() else {
            return;
        };
        let view = Buffer {
            name: name.to_string(),
            session: false,
            kind,
        };
        let buffer = match self.view_buffer() {
            Some(buffer) => {
                self.buffers[buffer] = view;
                buffer
            }
            None => {
                self.buffers.push(view);
                self.buffers.len() - 1
            }
        };
        self.show(main, buffer);
        let window = &mut self.windows[main];
        (window.row, window.col, window.top) = (row, 0, row.saturating_sub(3));
        self.sync();
    }

    /// Read the file on show again if it was written since.
    pub fn refresh_file(&mut self) {
        if let Some(buffer) = self.view_buffer()
            && let Kind::File(file) = &self.buffers[buffer].kind
            && let Some(file) = file.reread()
        {
            self.buffers[buffer].kind = Kind::File(file);
            self.sync();
        }
    }

    /// Point a window at a buffer. A terminal takes keys straight away.
    fn show(&mut self, window: usize, buffer: usize) {
        let insert = self.buffers[buffer].shell().is_some();
        if let Some(shell) = self.buffers[buffer].shell()
            && self.buffers[buffer].session
            && Some(window) == self.main_window()
        {
            self.current_session = shell.id;
        }
        let window = &mut self.windows[window];
        if window.buffer != buffer {
            window.buffer = buffer;
            window.insert = insert;
            (window.row, window.col, window.top) = (0, 0, 0);
        }
    }

    fn motion(&mut self, motion: Motion) {
        let window = &mut self.windows[self.focus];
        window.apply(motion, &self.buffers[window.buffer]);
    }

    /// Leave Terminal mode, starting the cursor where the terminal's own is.
    fn enter_normal(&mut self) {
        let window = &mut self.windows[self.focus];
        if !window.insert {
            return;
        }
        window.insert = false;
        if let Some(shell) = self.buffers[window.buffer].shell() {
            let cursor = shell.cursor();
            window.row = cursor.row;
            window.col = cursor.col;
        }
    }

    /// Move focus to the nearest visible window on that side of this one.
    fn focus_toward(&mut self, direction: Direction) {
        let from = self.windows[self.focus].area;
        // Where the cursor is on screen: of two windows equally near, the
        // one level with the cursor wins.
        let window = &self.windows[self.focus];
        let line = window.row.saturating_sub(window.top) as u16;
        let y = (from.y + line).min(from.bottom().saturating_sub(1));
        let x = (from.x + window.col as u16).min(from.right().saturating_sub(1));
        let gap = |low: u16, high: u16, at: u16| match at {
            at if at < low => low - at,
            at if at >= high => at + 1 - high,
            _ => 0,
        };
        // How far away a window is, if it lies in that direction: first along
        // the direction, then across it.
        let distance = |to: Rect| -> Option<(u16, u16)> {
            let (across_x, across_y) = (gap(to.x, to.right(), x), gap(to.y, to.bottom(), y));
            let beside = to.y < from.bottom() && from.y < to.bottom();
            let in_line = to.x < from.right() && from.x < to.right();
            match direction {
                Direction::Left if beside => Some((from.x.checked_sub(to.right())?, across_y)),
                Direction::Right if beside => Some((to.x.checked_sub(from.right())?, across_y)),
                Direction::Up if in_line => Some((from.y.checked_sub(to.bottom())?, across_x)),
                Direction::Down if in_line => Some((to.y.checked_sub(from.bottom())?, across_x)),
                _ => None,
            }
        };
        let nearest = (0..self.windows.len())
            .filter(|&i| i != self.focus && self.windows[i].is_visible())
            .filter_map(|i| Some((distance(self.windows[i].area)?, i)))
            .min();
        if let Some((_, window)) = nearest {
            self.focus = window;
            self.land();
        }
    }

    /// On arriving in the session tabs, start on the current session's tab.
    fn land(&mut self) {
        let window = &mut self.windows[self.focus];
        if let Kind::Sessions(sessions) = &self.buffers[window.buffer].kind {
            window.col = sessions.current_col();
        }
    }

    /// Show in the list of changes the repository the current session is in.
    pub fn set_status(&mut self, git: Option<Git>) {
        for buffer in &mut self.buffers {
            if let Kind::Changes(changes) = &mut buffer.kind {
                changes.git = git.clone();
            }
        }
    }

    /// Switch the side column between the changes and the files.
    pub fn toggle_side(&mut self) {
        let side = self.windows.iter().find(|w| w.place == Place::Side);
        let changes = side.is_some_and(|w| matches!(self.buffers[w.buffer].kind, Kind::Changes(_)));
        self.show_in_side(!changes);
    }

    /// Show the changes in the side column, or else the files.
    fn show_in_side(&mut self, changes: bool) {
        let wanted = |kind: &Kind| match kind {
            Kind::Changes(_) => changes,
            Kind::Tree(_) => !changes,
            _ => false,
        };
        let buffer = self.buffers.iter().position(|b| wanted(&b.kind));
        let side = self.windows.iter_mut().find(|w| w.place == Place::Side);
        if let (Some(buffer), Some(window)) = (buffer, side)
            && window.buffer != buffer
        {
            window.buffer = buffer;
            (window.row, window.col, window.top) = (0, 0, 0);
            self.sync();
        }
    }

    fn focus_next(&mut self) {
        let count = self.windows.len();
        if let Some(next) = (1..=count)
            .map(|step| (self.focus + step) % count)
            .find(|&i| self.windows[i].is_visible())
        {
            self.focus = next;
            self.land();
        }
    }
}

#[derive(Clone, Copy)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The first session, focused and taking keys, beside the tree and under
/// the session tabs.
fn initial_windows(area: Rect) -> Vec<Window> {
    let mut windows = vec![
        Window::new(0, Place::Main),
        // The side column starts on the changes; the tree is its other face.
        Window::new(3, Place::Side),
        Window::new(2, Place::Top),
    ];
    windows[0].insert = true;
    window::layout(area, &mut windows);
    windows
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
    use crate::tree;

    /// An 80x5 screen: the session tabs on the top row, then four rows with a
    /// 48-column session that has printed `output` beside the sample tree.
    pub fn app(output: &str) -> App {
        let windows = initial_windows(Rect::new(0, 0, 80, 5));
        let shell = Shell::detached(size_of(windows[0].area), output);
        let events = mpsc::unbounded_channel().0;
        let mut app = App::assemble(shell, tree::tests::sample(), windows, events, None);
        // Most tests are about the files, the side column's other face.
        app.toggle_side();
        app
    }

    /// A stand-in for a running program: a terminal with this id in a new buffer.
    fn add_terminal(app: &mut App, id: usize, session: bool) {
        let mut shell = Shell::detached(app.shell().unwrap().size(), "");
        shell.id = id;
        if session {
            app.add_session(shell, Saved::fresh(&[], "/srv/project".into()));
        } else {
            app.buffers.push(Buffer {
                name: "editor".into(),
                session: false,
                kind: Kind::Terminal(shell),
            });
        }
        app.sync();
    }

    fn tabs(app: &App) -> String {
        app.buffers[2].line_text(0)
    }

    /// As `app`, with the tree listing the real directory `root`.
    fn app_in(root: std::path::PathBuf) -> App {
        let mut app = app("");
        *app.tree_mut().unwrap() = Tree::new(root);
        app
    }

    fn tree_rows(app: &App) -> Vec<String> {
        (0..app.buffers[1].line_count())
            .map(|row| app.buffers[1].line_text(row))
            .collect()
    }

    fn key(c: char) -> KeyEvent {
        let code = match c {
            '\n' => KeyCode::Enter,
            '\x08' => KeyCode::Backspace,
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

    /// Press the prefix, then `keys`.
    fn prefix(app: &mut App, keys: &str) -> Vec<u8> {
        let mut out = app.on_key(ctrl(PREFIX));
        out.extend(feed(app, keys));
        out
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
    fn prefix_twice_sends_the_prefix_key_to_the_shell() {
        let mut app = app("");
        assert!(app.on_key(ctrl(PREFIX)).is_empty());
        assert_eq!(app.on_key(ctrl(PREFIX)), [0x02]);
        assert_eq!(feed(&mut app, ":"), b":");
    }

    #[test]
    fn unbound_key_after_prefix_is_dropped() {
        let mut app = app("");
        assert!(prefix(&mut app, "z").is_empty());
        assert_eq!(feed(&mut app, "z"), b"z");
    }

    #[test]
    fn normal_mode_starts_at_the_terminal_cursor_and_moves_over_scrollback() {
        // A 4-line screen that has scrolled: rows 0..=5, cursor on the last.
        let mut app = app("a\r\nb\r\nc\r\nd\r\ne\r\nlast");
        prefix(&mut app, "[");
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
        assert_eq!(feed(&mut app, "j"), b"j");
    }

    #[test]
    fn focus_moves_between_windows_and_remembers_each_mode() {
        let mut app = app("");
        prefix(&mut app, "l");
        assert_eq!((app.focus, app.mode()), (1, Mode::Normal));

        // The same motions work in the tree; it has no insert mode.
        assert!(feed(&mut app, "jjji").is_empty());
        assert_eq!((app.windows[1].row, app.mode()), (3, Mode::Normal));
        prefix(&mut app, "l");
        assert_eq!(app.focus, 1);

        // The shell was left in Terminal mode, so it is again on return.
        prefix(&mut app, "h");
        assert_eq!((app.focus, app.mode()), (0, Mode::Terminal));

        prefix(&mut app, "[");
        app.on_key(ctrl('w'));
        feed(&mut app, "w");
        assert_eq!(app.focus, 1);
        app.on_key(ctrl('w'));
        feed(&mut app, "h");
        assert_eq!((app.focus, app.mode()), (0, Mode::Normal));
    }

    #[test]
    fn focus_leaves_a_window_that_a_narrow_screen_hides() {
        let mut app = app("");
        prefix(&mut app, "l");
        app.set_area(Rect::new(0, 0, 40, 4));
        assert_eq!(app.focus, 0);
        assert_eq!(app.shell().unwrap().size().cols, 40);
    }

    #[test]
    fn enter_and_o_toggle_directories_in_the_tree() {
        let root = tree::tests::fixture("app-toggle");
        let mut app = app_in(root.clone());
        prefix(&mut app, "l");
        assert_eq!(
            tree_rows(&app)[1..],
            ["b/", "  d/", "  c.txt", ".hidden", "a.txt"]
        );

        feed(&mut app, "j\n");
        assert_eq!(tree_rows(&app)[1..], ["b/", ".hidden", "a.txt"]);
        feed(&mut app, "ojo");
        assert_eq!(tree_rows(&app)[3], "    deep.txt");
        assert_eq!((app.focus, app.buffers.len()), (1, 4));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn enter_shows_a_file_in_the_main_window() {
        let root = tree::tests::fixture("app-open");
        let mut app = app_in(root.clone());
        prefix(&mut app, "l");
        feed(&mut app, "G\n");
        // The file is in the main window; the cursor stays in the tree.
        assert_eq!((app.focus, app.windows[0].buffer), (1, 4));
        assert_eq!(app.buffers[4].name, "a.txt");
        assert_eq!(app.buffers[4].line_text(1), "    world");
        prefix(&mut app, "h");
        feed(&mut app, "j$");
        assert_eq!((app.windows[0].row, app.windows[0].col), (1, 8));
        assert_eq!(app.mode(), Mode::Normal);

        // Another file takes its place, and `q` gives the session back.
        prefix(&mut app, "l");
        feed(&mut app, "ko");
        assert_eq!(
            (app.buffers.len(), app.buffers[4].name.as_str()),
            (5, ".hidden")
        );
        feed(&mut app, "q");
        assert_eq!((app.buffers.len(), app.windows[0].buffer), (4, 0));
        prefix(&mut app, "h");
        assert_eq!(app.mode(), Mode::Terminal);
        assert_eq!(feed(&mut app, "x"), b"x");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_that_cannot_be_shown_is_reported() {
        let mut app = app("");
        prefix(&mut app, "l");
        // Enter on the tree's root row, and on a file that is gone, do no harm.
        feed(&mut app, "gg\nG\n");
        assert!(
            app.message.starts_with("Cannot open Cargo.toml:"),
            "{}",
            app.message
        );
        assert_eq!(app.buffers.len(), 4);
        // The next key clears the message.
        feed(&mut app, "k");
        assert_eq!(app.message, "");
    }

    #[test]
    fn the_prefix_waits_a_moment_for_the_key_after_it() {
        let mut app = app("");
        assert!(!app.prefix_pending());
        app.on_key(ctrl(PREFIX));
        assert!(app.prefix_pending());
        let pressed = app.prefix_at.unwrap();
        app.expire_prefix(pressed + Duration::from_millis(500));
        assert!(app.prefix_pending());
        // Left alone, it is let go, and the next key is an ordinary one.
        app.expire_prefix(pressed + PREFIX_WAIT);
        assert!(!app.prefix_pending());
        assert_eq!(feed(&mut app, "l"), b"l");

        // A key in time is taken as a command, and the wait is over.
        prefix(&mut app, "l");
        assert_eq!((app.focus, app.prefix_pending()), (1, false));
    }

    #[test]
    fn minus_goes_up_to_the_parent_directory() {
        let root = tree::tests::fixture("app-up");
        let mut app = app_in(root.join("b"));
        prefix(&mut app, "l");
        feed(&mut app, "-");
        assert_eq!(app.tree_mut().unwrap().root, root);
        assert_eq!(app.buffers[1].line_text(app.windows[1].row), "b/");
        // Outside a tree the key does nothing.
        prefix(&mut app, "h");
        prefix(&mut app, "[");
        feed(&mut app, "-\n");
        assert_eq!(app.tree_mut().unwrap().root, root);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_program_that_ends_gives_its_window_back_to_the_session() {
        let mut app = app("");
        add_terminal(&mut app, 7, false);
        app.show(0, 4);
        assert_eq!(app.mode(), Mode::Terminal);

        app.on_term_event(7, TermEvent::Exit);
        assert_eq!(app.buffers.len(), 4);
        assert_eq!((app.windows[0].buffer, app.mode()), (0, Mode::Terminal));
        // Its second exit notice, and events from unknown terminals, are ignored.
        app.on_term_event(7, TermEvent::Exit);
        assert_eq!(app.buffers.len(), 4);
        assert!(!app.should_quit);
    }

    #[test]
    fn tabs_show_sessions_and_switch_between_them() {
        let mut app = app("");
        assert_eq!(tabs(&app), " 1 shell │ +");

        add_terminal(&mut app, 5, true);
        assert_eq!(tabs(&app), " 1 shell │ 2 shell │ +");
        assert_eq!(
            (app.focus, app.windows[0].buffer, app.mode()),
            (0, 4, Mode::Terminal)
        );
        assert_eq!(app.shell().unwrap().id, 5);

        // A session's tab carries the title its program sets.
        app.on_term_event(5, TermEvent::Title(" fix the bug ".into()));
        app.sync();
        assert_eq!(tabs(&app), " 1 shell │ 2 fix the bug │ +");

        // Up from the main window is the tab row, starting on the current tab.
        prefix(&mut app, "k");
        assert_eq!((app.focus, app.mode()), (2, Mode::Normal));
        assert_eq!(app.windows[2].col, 11);
        // `h` and `l` go from tab to tab; Enter shows the session under the cursor.
        feed(&mut app, "lh");
        assert_eq!(app.windows[2].col, 11);
        feed(&mut app, "hh\n");
        assert_eq!(
            (app.focus, app.windows[0].buffer, app.mode()),
            (0, 0, Mode::Terminal)
        );
        assert_eq!(app.shell().unwrap().id, 0);
        assert_eq!(feed(&mut app, "x"), b"x");

        // Down from the tabs is the main window again.
        prefix(&mut app, "k");
        prefix(&mut app, "j");
        assert_eq!(app.focus, 0);
    }

    #[test]
    fn prefix_keys_switch_sessions_without_leaving_the_main_window() {
        let mut app = app("");
        add_terminal(&mut app, 5, true);
        add_terminal(&mut app, 6, true);
        let current = |app: &App| app.shell().unwrap().id;

        prefix(&mut app, "1");
        assert_eq!((current(&app), app.mode()), (0, Mode::Terminal));
        prefix(&mut app, "3");
        assert_eq!(current(&app), 6);
        prefix(&mut app, "9");
        assert_eq!(current(&app), 6);
        prefix(&mut app, "n");
        assert_eq!(current(&app), 0);
        prefix(&mut app, "p");
        prefix(&mut app, "p");
        assert_eq!(current(&app), 5);
        assert_eq!(app.focus, 0);
    }

    #[test]
    fn a_session_that_ends_leaves_the_tabs_and_the_last_one_ends_the_app() {
        let mut app = app("");
        add_terminal(&mut app, 5, true);
        add_terminal(&mut app, 6, false);
        app.show(0, 4);

        // The editor closes: back to the session it was opened over.
        app.on_term_event(6, TermEvent::Exit);
        assert_eq!(app.buffers[app.windows[0].buffer].shell().unwrap().id, 5);

        app.on_term_event(5, TermEvent::Exit);
        assert_eq!(tabs(&app), " 1 shell │ +");
        assert_eq!((app.windows[0].buffer, app.mode()), (0, Mode::Terminal));
        assert!(!app.should_quit);

        app.on_term_event(0, TermEvent::Exit);
        assert!(app.should_quit);
    }

    #[test]
    fn the_side_column_shows_the_changes_or_the_files() {
        let mut app = app("");
        let side = |app: &App| app.buffers[app.windows[1].buffer].name.clone();
        app.toggle_side();
        assert_eq!(side(&app), "changes");

        // From anywhere after the prefix, or with `f` and `c` inside the column.
        prefix(&mut app, "t");
        assert_eq!((side(&app), app.focus), ("tree".to_string(), 0));
        prefix(&mut app, "l");
        feed(&mut app, "c");
        assert_eq!((side(&app), app.focus), ("changes".to_string(), 1));
        feed(&mut app, "cf");
        assert_eq!(side(&app), "tree");
        feed(&mut app, "c");
        assert_eq!(feed(&mut app, "j"), b"");
    }

    #[test]
    fn enter_on_a_change_shows_its_diff_and_q_puts_it_away() {
        let mut app = app("");
        let file = |status, path: &str| Change {
            status,
            path: path.into(),
        };
        app.set_status(Some(Git {
            project: "project".into(),
            branch: "main".into(),
            changes: 2,
            root: "/srv/project".into(),
            base: None,
            against: None,
            files: vec![file('M', "a.txt"), file('?', "b.txt")],
        }));
        prefix(&mut app, "t");
        prefix(&mut app, "l");
        feed(&mut app, "jj\n");
        // The diff is in the main window; the cursor stays in the list.
        assert_eq!((app.focus, app.windows[0].buffer), (1, 4));
        assert_eq!(app.buffers[4].line_text(0), "? b.txt");
        assert_eq!(app.diff_shown().unwrap().1, file('?', "b.txt"));
        assert!(app.diff_is_plain());

        // Another file takes its place, and fresh lines replace old ones.
        feed(&mut app, "k\n");
        assert_eq!(
            (app.buffers.len(), app.buffers[4].line_text(0)),
            (5, "M a.txt".into())
        );
        app.set_diff(Diff::new(file('?', "b.txt"), vec!["+stale".into(); 5]));
        app.set_diff(Diff::new(
            file('M', "a.txt"),
            vec!["+fresh".into(), "+lines".into()],
        ));
        assert_eq!(app.buffers[4].line_count(), 3);

        feed(&mut app, "q");
        assert_eq!((app.buffers.len(), app.windows[0].buffer), (4, 0));
        assert_eq!(app.diff_shown(), None);
    }
}

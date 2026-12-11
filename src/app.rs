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
    prompt::Prompt,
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
    /// When the prefix key was pressed, while the key after it is awaited.
    prefix_at: Option<Instant>,
    /// Last status or error message, shown until the next key press.
    pub message: String,
    pub should_quit: bool,
    pending: Option<Pending>,
    /// The question of where a new session starts, while it is being asked.
    pub prompt: Option<Prompt>,
    /// The directory vilu was started in. Tabs elsewhere say where they are.
    home: PathBuf,
    /// What a new session runs, or `None` when the user's shell stands in for it.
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
        let mut session_command = Some(command.to_vec());
        if started.is_empty() {
            let plan = Saved::fresh(command, here.clone());
            match start(0, &plan) {
                Ok(shell) => started.push((shell, plan)),
                Err(err) => {
                    let shell = Shell::spawn(0, size, None, None, events.clone())?;
                    message = format!("{err}. Started your shell instead.");
                    session_command = None;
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
        let terminals = app.session_terminals();
        app.show_session(terminals[current.min(terminals.len() - 1)]);
        // The tree lists where the current session is now.
        if let Some(cwd) = app.shell().and_then(Shell::cwd)
            && let Some(tree) = app.tree_mut()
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
        for shell in self.buffers.iter().filter_map(Buffer::shell) {
            let Some(saved) = self.saved.get_mut(&shell.id) else {
                continue;
            };
            if shell.id == self.current_session {
                state.current = state.sessions.len();
            }
            match saved.id {
                // Claude Code may have moved on to another conversation since
                // it started. What it last said is kept, as its note is gone
                // by the time it has exited.
                Some(_) => {
                    if let Some((id, dir)) = shell.pid.and_then(state::running_claude) {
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
        plan: Saved,
        tree: Tree,
        windows: Vec<Window>,
        events: Events,
        command: Option<Vec<String>>,
    ) -> App {
        let terminal = shell.id;
        let mut app = App {
            buffers: vec![
                Buffer {
                    kind: Kind::Terminal(shell),
                },
                Buffer {
                    kind: Kind::Tree(tree),
                },
                Buffer {
                    kind: Kind::Sessions(Sessions::default()),
                },
                Buffer {
                    kind: Kind::Changes(Changes::default()),
                },
            ],
            windows,
            focus: MAIN,
            prefix_at: None,
            message: String::new(),
            should_quit: false,
            pending: None,
            prompt: None,
            home: plan.dir.clone(),
            command,
            saved: HashMap::from([(terminal, plan)]),
            current_session: terminal,
            events,
            next_terminal: terminal + 1,
        };
        app.sync();
        app
    }

    /// Handle an event from the terminal with this id.
    pub fn on_term_event(&mut self, id: usize, event: TermEvent) {
        let Some(index) = self.session_buffer(id) else {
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
            TermEvent::Title(title) => {
                let title = title.trim();
                if let Some(saved) = self.saved.get_mut(&id)
                    && !title.is_empty()
                {
                    saved.name = title.to_string();
                }
            }
            // A program that ends gives its window back. The app lives as
            // long as it has a session.
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                self.close_buffer(index);
                self.should_quit = !self.buffers.iter().any(|buffer| buffer.shell().is_some());
            }
            _ => {}
        }
    }

    /// Remove a buffer. If the main window showed it, it goes back to a session.
    fn close_buffer(&mut self, index: usize) {
        self.buffers.remove(index);
        let orphaned = self.windows[MAIN].buffer == index;
        for window in &mut self.windows {
            if window.buffer > index {
                window.buffer -= 1;
            }
        }
        if orphaned {
            // Out of range, so `show` sees a change of buffer.
            self.windows[MAIN].buffer = usize::MAX;
            self.show(MAIN, self.fallback_buffer());
        }
        self.sync();
    }

    /// The buffer of the session with this terminal id.
    fn session_buffer(&self, terminal: usize) -> Option<usize> {
        let is_it = |buffer: &Buffer| buffer.shell().is_some_and(|shell| shell.id == terminal);
        self.buffers.iter().position(is_it)
    }

    /// What the main window shows when its buffer is gone: the current
    /// session, else any session.
    fn fallback_buffer(&self) -> usize {
        self.session_buffer(self.current_session)
            .or_else(|| self.buffers.iter().position(|b| b.shell().is_some()))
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
            self.focus = MAIN;
        }
        self.sync();
    }

    /// Bring the session list up to date, then every window's cursor and
    /// view in line with its buffer.
    pub fn sync(&mut self) {
        let rows: Vec<sessions::Row> = self
            .buffers
            .iter()
            .filter_map(|buffer| {
                let terminal = buffer.shell()?.id;
                Some(sessions::Row {
                    terminal,
                    name: label(self.saved.get(&terminal)?, &self.home),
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
        self.buffers[self.fallback_buffer()].shell()
    }

    /// The shell that keys and pastes go to: the focused window's, in
    /// Terminal mode, unless the prompt is taking them.
    pub fn input_shell(&self) -> Option<&Shell> {
        let window = &self.windows[self.focus];
        let shell = self.buffers[window.buffer].shell();
        shell.filter(|_| window.insert && self.prompt.is_none())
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
        if self.prefix_at.is_some_and(waited) {
            (self.pending, self.prefix_at) = (None, None);
        }
    }

    fn dispatch(&mut self, key: KeyEvent) -> Vec<u8> {
        if self.prompt.is_some() {
            self.on_prompt(key);
            return Vec::new();
        }
        let is_prefix = keys::is_ctrl(key, PREFIX);
        let pending = self.pending.take();
        self.prefix_at = None;
        match pending {
            // Prefix twice sends the prefix key itself to the shell.
            Some(Pending::Prefix) if is_prefix => {}
            Some(pending) => {
                self.on_pending(pending, key);
                return Vec::new();
            }
            None if is_prefix => {
                self.pending = Some(Pending::Prefix);
                self.prefix_at = Some(Instant::now());
                return Vec::new();
            }
            None => {}
        }
        if let Some(shell) = self.input_shell() {
            return keys::encode(key, shell.mode().contains(TermMode::APP_CURSOR));
        }
        self.on_normal(key);
        Vec::new()
    }

    fn on_pending(&mut self, pending: Pending, key: KeyEvent) {
        let direction = match key.code {
            KeyCode::Char('h') | KeyCode::Left => Some(Direction::Left),
            KeyCode::Char('l') | KeyCode::Right => Some(Direction::Right),
            KeyCode::Char('k') | KeyCode::Up => Some(Direction::Up),
            KeyCode::Char('j') | KeyCode::Down => Some(Direction::Down),
            _ => None,
        };
        if let (Pending::Prefix | Pending::CtrlW, Some(direction)) = (&pending, direction) {
            return self.focus_toward(direction);
        }
        match (pending, key.code) {
            (Pending::Prefix, KeyCode::Char('[') | KeyCode::Esc) => self.enter_normal(),
            (Pending::Prefix, KeyCode::Char('o')) | (Pending::CtrlW, KeyCode::Char('w')) => {
                self.focus_next()
            }
            (Pending::Prefix, KeyCode::Char('c')) => self.new_session(),
            (Pending::Prefix, KeyCode::Char('C')) => self.ask_where(),
            (Pending::Prefix, KeyCode::Char('d')) => self.close_session(),
            (Pending::Prefix, KeyCode::Char('t')) => self.toggle_side(),
            // Leaves with the sessions still saved, to be restored next time.
            (Pending::Prefix, KeyCode::Char('q')) => self.should_quit = true,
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
            KeyCode::Char('s') => self.session_under_cursor(),
            // In the side column: the files, or the changes.
            KeyCode::Char('f') if self.focus == SIDE => self.show_in_side(false),
            KeyCode::Char('c') if self.focus == SIDE => self.show_in_side(true),
            _ => {}
        }
    }

    /// Act on the row under the cursor: a directory opens or closes, a file
    /// is shown, a change shows its diff, a tab shows its session.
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
            Kind::Changes(_) => self.show_diff(row),
            _ => {}
        }
    }

    /// The terminal ids of the sessions, in tab order.
    fn session_terminals(&self) -> Vec<usize> {
        let shells = self.buffers.iter().filter_map(Buffer::shell);
        shells.map(|shell| shell.id).collect()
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
        if let Some(buffer) = self.session_buffer(terminal) {
            self.show(MAIN, buffer);
            self.focus = MAIN;
        }
    }

    /// End the current session: its program is hung up on and its tab goes,
    /// leaving the one after it, or else before it. The last session takes
    /// vilu with it.
    fn close_session(&mut self) {
        let sessions = self.session_terminals();
        let Some(at) = sessions.iter().position(|&id| id == self.current_session) else {
            return;
        };
        if let Some(index) = self.session_buffer(self.current_session) {
            self.close_buffer(index);
        }
        match sessions
            .get(at + 1)
            .or(at.checked_sub(1).map(|i| &sessions[i]))
        {
            Some(&next) => self.show_session(next),
            None => self.should_quit = true,
        }
    }

    /// Start another session, in the directory the tree shows.
    fn new_session(&mut self) {
        let tree = self.tree_mut().map(|tree| tree.root.clone());
        self.new_session_in(tree.unwrap_or_default());
    }

    /// In the tree: start a session in the directory under the cursor, or
    /// the one that holds the file there.
    fn session_under_cursor(&mut self) {
        let window = &self.windows[self.focus];
        let Kind::Tree(tree) = &self.buffers[window.buffer].kind else {
            return;
        };
        let dir = match tree.entry(window.row) {
            Some(entry) if entry.is_dir => Some(entry.path.as_path()),
            Some(entry) => entry.path.parent(),
            None => Some(tree.root.as_path()),
        };
        if let Some(dir) = dir.map(Path::to_path_buf) {
            self.new_session_in(dir);
        }
    }

    /// Ask which directory to start a session in, beginning from where the
    /// current session is.
    fn ask_where(&mut self) {
        let saved = self.saved.get(&self.current_session);
        let dir = self.shell().and_then(Shell::cwd);
        let dir = dir.or_else(|| Some(saved?.dir.clone()));
        self.prompt = Some(Prompt::new(dir.unwrap_or_else(|| self.home.clone())));
    }

    /// A key typed at the prompt. With Ctrl, `j` and `k` (or `n` and `p`)
    /// move through the matches, `l` steps into one and `h` back out; Tab
    /// completes, Enter starts the session and Esc gives up.
    fn on_prompt(&mut self, key: KeyEvent) {
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Char('c' | 'g') if ctrl => self.prompt = None,
            KeyCode::Char('u') if ctrl => prompt.clear(),
            KeyCode::Char('w' | 'h') if ctrl => prompt.delete_segment(),
            KeyCode::Char('j' | 'n') if ctrl => prompt.select(1),
            KeyCode::Char('k' | 'p') if ctrl => prompt.select(-1),
            KeyCode::Char('l') if ctrl => prompt.complete(),
            KeyCode::Char(_) if ctrl || alt => {}
            KeyCode::Char(c) => prompt.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => prompt.backspace(),
            KeyCode::Tab => prompt.complete(),
            KeyCode::Enter => match prompt.dir() {
                Some(dir) => {
                    self.prompt = None;
                    self.new_session_in(dir);
                }
                None => prompt.note = "not a directory".into(),
            },
            _ => {}
        }
    }

    fn new_session_in(&mut self, dir: PathBuf) {
        let size = size_of(self.windows[MAIN].area);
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
            kind: Kind::Terminal(shell),
        });
        self.saved.insert(terminal, saved);
        self.show_session(terminal);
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

    fn changes(&self) -> Option<&Changes> {
        self.buffers.iter().find_map(|buffer| match &buffer.kind {
            Kind::Changes(changes) => Some(changes),
            _ => None,
        })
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
        self.show_view(Kind::Diff(diff), start);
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
        let buffer = self.view_buffer()?;
        let Kind::Diff(diff) = &self.buffers[buffer].kind else {
            return None;
        };
        let git = self.changes()?.git.as_ref()?;
        let on_screen = self.windows[MAIN].buffer == buffer;
        on_screen.then(|| {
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
        if let Some(buffer) = self.view_buffer()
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
        match File::open(path) {
            Ok(file) => self.show_view(Kind::File(file), 0),
            Err(err) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.message = format!("Cannot open {name}: {err}");
            }
        }
    }

    /// The buffer for looking at a file or a diff. There is one, which the
    /// next thing looked at takes over.
    fn view_buffer(&self) -> Option<usize> {
        let is_view = |buffer: &Buffer| matches!(buffer.kind, Kind::Diff(_) | Kind::File(_));
        self.buffers.iter().position(is_view)
    }

    /// Put `kind` in the main window with the cursor on `row`.
    fn show_view(&mut self, kind: Kind, row: usize) {
        let view = Buffer { kind };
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
        self.show(MAIN, buffer);
        let window = &mut self.windows[MAIN];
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

    /// Point a window at a buffer. A session becomes the current one and
    /// takes keys straight away.
    fn show(&mut self, window: usize, buffer: usize) {
        let shell = self.buffers[buffer].shell();
        if let Some(shell) = shell {
            self.current_session = shell.id;
        }
        let window = &mut self.windows[window];
        if window.buffer != buffer {
            window.buffer = buffer;
            window.insert = shell.is_some();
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
        // Left of the side column is the main window, even from its top row,
        // which is level with the tabs.
        let leaving_side = self.focus == SIDE && matches!(direction, Direction::Left);
        let nearest = if leaving_side {
            Some(MAIN)
        } else {
            nearest.map(|(_, i)| i)
        };
        if let Some(window) = nearest {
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
    fn toggle_side(&mut self) {
        let shown = &self.buffers[self.windows[SIDE].buffer].kind;
        self.show_in_side(!matches!(shown, Kind::Changes(_)));
    }

    /// Show the changes in the side column, or else the files.
    fn show_in_side(&mut self, changes: bool) {
        let wanted = |buffer: &Buffer| match buffer.kind {
            Kind::Changes(_) => changes,
            Kind::Tree(_) => !changes,
            _ => false,
        };
        if let Some(buffer) = self.buffers.iter().position(wanted) {
            self.show(SIDE, buffer);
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

/// Where `initial_windows` puts the main window and the side column.
const MAIN: usize = 0;
const SIDE: usize = 1;

/// The first session, focused and taking keys, beside the side column and
/// under the session tabs.
fn initial_windows(area: Rect) -> Vec<Window> {
    let mut windows = vec![
        Window::new(0, Place::Main),
        // The side column starts on the changes; the tree is its other face.
        Window::new(3, Place::Side),
        Window::new(2, Place::Top),
    ];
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
    use crate::tree;

    /// An 80x5 screen: the session tabs on the top row, then four rows with a
    /// 48-column session that has printed `output` beside the sample tree.
    pub fn app(output: &str) -> App {
        let windows = initial_windows(Rect::new(0, 0, 80, 5));
        let shell = Shell::detached(size_of(windows[0].area), output);
        let plan = Saved::fresh(&[], "/srv/project".into());
        let events = mpsc::unbounded_channel().0;
        let mut app = App::assemble(shell, plan, tree::tests::sample(), windows, events, None);
        // Most tests are about the files, the side column's other face.
        app.toggle_side();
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
        let is_tabs = |buffer: &&Buffer| matches!(buffer.kind, Kind::Sessions(_));
        app.buffers.iter().find(is_tabs).unwrap().line_text(0)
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

    /// A session of `sh`, so that starting another does not depend on the
    /// user's shell.
    fn app_running_sh(root: std::path::PathBuf) -> App {
        let mut app = app_in(root.clone());
        app.command = Some(vec!["sh".into()]);
        app.saved.get_mut(&0).unwrap().dir = root.clone();
        app.home = root;
        app
    }

    #[test]
    fn s_in_the_tree_starts_a_session_in_the_directory_under_the_cursor() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-session")).unwrap();
        let mut app = app_running_sh(root.clone());
        prefix(&mut app, "l");
        // Row 1 is `b/`; a file stands for the directory that holds it.
        feed(&mut app, "js");
        assert_eq!(app.saved[&1].dir, root.join("b"));
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        assert_eq!(app.shell().unwrap().cwd(), Some(root.join("b")));
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh │ +");

        prefix(&mut app, "l");
        feed(&mut app, "Gs");
        assert_eq!(app.saved[&2].dir, root);
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh │ 3 sh │ +");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_prompt_takes_a_path_and_starts_a_session_there() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-prompt")).unwrap();
        let mut app = app_running_sh(root.clone());

        // It starts from the current session's directory and takes every key.
        assert!(prefix(&mut app, "C").is_empty());
        let text = |app: &App| app.prompt.as_ref().unwrap().text.clone();
        assert!(text(&app).ends_with("/"));
        assert!(app.input_shell().is_none());
        assert!(feed(&mut app, "b/x").is_empty());
        app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert!(text(&app).ends_with("/b/d/"));

        // The matches are moved through and stepped into without typing.
        app.on_key(ctrl('h'));
        assert!(text(&app).ends_with("/b/"));
        app.on_key(ctrl('j'));
        assert_eq!(app.prompt.as_ref().unwrap().selected, Some(0));
        app.on_key(ctrl('l'));
        assert!(text(&app).ends_with("/b/d/"));

        // What is not a directory is refused, and the prompt stays.
        feed(&mut app, "nowhere\n");
        assert_eq!(app.prompt.as_ref().unwrap().note, "not a directory");
        app.on_key(ctrl('w'));
        feed(&mut app, "\n");
        assert!(app.prompt.is_none());
        assert_eq!(app.saved[&1].dir, root.join("b/d"));
        assert_eq!(tabs(&app), " 1 shell │ 2 d: sh │ +");

        // Esc gives up, back to the session.
        prefix(&mut app, "C");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.prompt.is_none());
        assert_eq!(app.session_terminals().len(), 2);
        assert_eq!(feed(&mut app, "x"), b"x");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn prefix_d_ends_the_current_session_and_its_program() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-close")).unwrap();
        let mut app = app_running_sh(root.clone());
        prefix(&mut app, "c");
        prefix(&mut app, "c");
        let pid = app.shell().unwrap().pid.unwrap();
        let running = |pid: u32| {
            let status = std::fs::read_to_string(format!("/proc/{pid}/stat"));
            // A program that was hung up on lingers as a zombie until reaped.
            status.is_ok_and(|status| !status.contains(") Z "))
        };
        assert!(running(pid));

        // The last tab gives way to the one before it, a middle one to the next.
        prefix(&mut app, "d");
        assert_eq!(tabs(&app), " 1 shell │ 2 sh │ +");
        assert_eq!((app.shell().unwrap().id, app.mode()), (1, Mode::Terminal));
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !running(pid)
        });
        assert!(gone);
        prefix(&mut app, "1");
        prefix(&mut app, "d");
        assert_eq!(
            (tabs(&app).as_str(), app.shell().unwrap().id),
            (" 1 sh │ +", 1)
        );
        assert!(!app.should_quit);

        prefix(&mut app, "d");
        assert!(app.should_quit);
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
        assert_eq!(app.buffers[4].line_text(1), "    world");
        prefix(&mut app, "h");
        feed(&mut app, "j$");
        assert_eq!((app.windows[0].row, app.windows[0].col), (1, 8));
        assert_eq!(app.mode(), Mode::Normal);

        // Another file takes its place, and `q` gives the session back.
        prefix(&mut app, "l");
        feed(&mut app, "ko");
        assert_eq!((app.buffers.len(), app.buffers[4].line_count()), (5, 1));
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
    fn tabs_show_sessions_and_switch_between_them() {
        let mut app = app("");
        assert_eq!(tabs(&app), " 1 shell │ +");

        add_session(&mut app, 5);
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
        add_session(&mut app, 5);
        add_session(&mut app, 6);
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
    fn left_of_the_side_column_is_the_main_window_even_from_its_top_row() {
        let mut app = app("");
        app.focus = SIDE;
        assert_eq!(app.windows[SIDE].row, 0);

        app.on_key(ctrl('b'));
        app.on_key(key('h'));
        assert_eq!(app.focus, MAIN);
    }

    #[test]
    fn prefix_q_quits_with_the_sessions_still_open() {
        let mut app = app("");
        add_session(&mut app, 5);

        app.on_key(ctrl('b'));
        app.on_key(key('q'));
        assert!(app.should_quit);
        assert_eq!(tabs(&app), " 1 shell │ 2 shell │ +");
    }

    #[test]
    fn a_session_that_ends_leaves_the_tabs_and_the_last_one_ends_the_app() {
        let mut app = app("");
        add_session(&mut app, 5);

        app.on_term_event(5, TermEvent::Exit);
        assert_eq!(tabs(&app), " 1 shell │ +");
        assert_eq!((app.windows[0].buffer, app.mode()), (0, Mode::Terminal));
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
        let shows_changes =
            |app: &App| matches!(app.buffers[app.windows[1].buffer].kind, Kind::Changes(_));
        app.toggle_side();
        assert!(shows_changes(&app));

        // From anywhere after the prefix, or with `f` and `c` inside the column.
        prefix(&mut app, "t");
        assert_eq!((shows_changes(&app), app.focus), (false, 0));
        prefix(&mut app, "l");
        feed(&mut app, "c");
        assert_eq!((shows_changes(&app), app.focus), (true, 1));
        feed(&mut app, "cf");
        assert!(!shows_changes(&app));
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

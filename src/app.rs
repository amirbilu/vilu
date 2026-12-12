use std::{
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
use ratatui::{layout::Rect, text::Line};
use tokio::sync::mpsc;

use crate::{
    agent::{self, Agent},
    buffer::Buffer,
    changes::Changes,
    diff::Diff,
    file::File,
    git::{self, Change},
    keys,
    prompt::Prompt,
    sessions::{self, Sessions, Tab},
    shell::{Events, Shell, Size},
    state::{self, Saved, State},
    tree::Tree,
    window::{self, MAIN, Motion, SIDE, TOP, Window},
};

/// Pressed with Ctrl, as in vim, even while typing: the key after it moves
/// to another window or leaves the typing. `Ctrl-w .` sends a real one.
pub const ESCAPE: char = 'w';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Keys go to the terminal in the focused window.
    Terminal,
    Normal,
}

/// A key that waits for the next one to complete it.
enum Pending {
    /// `Ctrl-\`, before `Ctrl-n` leaves the typing.
    Backslash,
    G,
    CtrlW,
    /// `z`, before where to put the cursor's row; `Z`, before `Z` or `Q`.
    Place,
    Close,
    /// `]` or `[`, before what to go to the next or the last of.
    Next(bool),
    /// A `j` typed to the agent, held until it is sent: if `k` comes next,
    /// it was the way out of typing.
    J(Instant),
    /// `y`, before `y` for the cursor's line.
    Y,
    /// `Ctrl-w "`, before the register to put in.
    Register,
}

/// How long a `j` is held for the `k` that would make it `jk`.
pub const JK_WAIT: Duration = Duration::from_millis(300);

/// A running session, and what is saved about it.
struct Session {
    shell: Shell,
    saved: Saved,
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
    pending: Option<Pending>,
    /// The question of where a new session starts, while it is being asked.
    pub prompt: Option<Prompt>,
    /// The number typed before a key: how many times, or which line.
    count: usize,
    /// A search (`/` or `?`) or a command (`:`) being typed on the bottom row.
    pub line: Option<(char, String)>,
    /// What was last searched for, and whether that was backwards.
    search: (String, bool),
    /// The row a selection of lines in the main window began on, while
    /// one is being made with `V`. It runs from there to the cursor.
    pub visual: Option<usize>,
    /// A file to open in the user's editor, and the line to open it at,
    /// until the main loop hands the screen over to it.
    pub edit: Option<(PathBuf, usize)>,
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
                    let shell = Shell::spawn(0, size, &[], None, events.clone())?;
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
        let agent = Agent::of(&self.command);
        for Session { shell, saved } in &mut self.sessions {
            if shell.id == self.current {
                state.current = state.sessions.len();
            }
            match saved.id {
                // The agent may have moved on to another conversation since
                // it started. What it last said is kept, as it may no longer
                // say once it has exited.
                Some(_) => {
                    let current = shell
                        .pid
                        .zip(agent)
                        .and_then(|(pid, agent)| agent.current(pid));
                    if let Some((id, dir)) = current {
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
        saved: Saved,
        tree: Tree,
        windows: [Window; 3],
        events: Events,
        command: Vec<String>,
    ) -> App {
        let terminal = shell.id;
        let mut app = App {
            home: saved.dir.clone(),
            sessions: vec![Session { shell, saved }],
            current: terminal,
            view: None,
            tree,
            changes: Changes::default(),
            tabs: Sessions::default(),
            // The side column starts on the changes; the files are its other face.
            side: Side::Changes,
            windows,
            focus: MAIN,
            message: String::new(),
            should_quit: false,
            pending: None,
            prompt: None,
            count: 0,
            line: None,
            search: Default::default(),
            visual: None,
            edit: None,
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
        let row = |session: &Session| sessions::Row {
            terminal: session.shell.id,
            name: label(&session.saved, &self.home),
            current: session.shell.id == self.current,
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
    /// in Terminal mode, unless the prompt is taking them.
    pub fn input_shell(&self) -> Option<&Shell> {
        let typing = self.focus == MAIN && self.windows[MAIN].insert && self.prompt.is_none();
        self.shell().filter(|_| typing && self.view.is_none())
    }

    /// Handle a key press. Returns the bytes to send to the input shell, if any.
    pub fn on_key(&mut self, key: KeyEvent) -> Vec<u8> {
        self.message.clear();
        let bytes = self.dispatch(key);
        self.sync();
        bytes
    }

    /// When the `j` held for a `k` is due to go to the agent, if one is.
    pub fn j_due(&self) -> Option<Instant> {
        match self.pending {
            Some(Pending::J(at)) => Some(at + JK_WAIT),
            _ => None,
        }
    }

    /// The `j` held for a `k`, which none came after.
    pub fn send_j(&mut self) -> Vec<u8> {
        match self.pending.take() {
            Some(Pending::J(_)) => b"j".to_vec(),
            pending => {
                self.pending = pending;
                Vec::new()
            }
        }
    }

    /// The key pressed while the key after it is awaited, to show.
    pub fn pending_mark(&self) -> Option<&'static str> {
        match self.pending {
            Some(Pending::CtrlW) => Some("^W"),
            Some(Pending::Backslash) => Some("^\\"),
            _ => None,
        }
    }

    fn dispatch(&mut self, key: KeyEvent) -> Vec<u8> {
        if self.prompt.is_some() {
            self.on_prompt(key);
            return Vec::new();
        }
        if self.line.is_some() {
            self.on_line(key);
            return Vec::new();
        }
        // Terminals tell `Ctrl-\` apart from `Ctrl-4` in different ways.
        let backslash = keys::is_ctrl(key, '\\') || keys::is_ctrl(key, '4');
        match self.pending.take() {
            // As in vim: `Ctrl-w .` and `Ctrl-w Ctrl-\` send those keys
            // through, `Ctrl-\ Ctrl-n` leaves the typing, and `Ctrl-\`
            // before anything else goes through with it.
            Some(Pending::CtrlW) if key == KeyEvent::from(KeyCode::Char('.')) => return vec![0x17],
            Some(Pending::CtrlW) if backslash => return vec![0x1c],
            Some(Pending::Backslash) if keys::is_ctrl(key, 'n') => {
                self.enter_normal();
                return Vec::new();
            }
            Some(Pending::Backslash) => return [vec![0x1c], self.dispatch(key)].concat(),
            Some(Pending::J(_)) if key == KeyEvent::from(KeyCode::Char('k')) => {
                self.enter_normal();
                return Vec::new();
            }
            Some(Pending::J(_)) => return [b"j".to_vec(), self.dispatch(key)].concat(),
            Some(pending) => {
                self.on_pending(pending, key);
                return Vec::new();
            }
            None => {}
        }
        if let Some(shell) = self.input_shell() {
            if keys::is_ctrl(key, ESCAPE) || backslash {
                self.pending = Some(if backslash {
                    Pending::Backslash
                } else {
                    Pending::CtrlW
                });
                return Vec::new();
            }
            // `jk` leaves typing, as many map it in vim. Claude Code has the
            // whole screen as vim or less would, so that is no exception.
            if key == KeyEvent::from(KeyCode::Char('j')) {
                self.pending = Some(Pending::J(Instant::now()));
                return Vec::new();
            }
            return keys::encode(key, shell.mode().contains(TermMode::APP_CURSOR));
        }
        self.on_normal(key);
        Vec::new()
    }

    fn on_pending(&mut self, pending: Pending, key: KeyEvent) {
        use KeyCode::{Char, Down, Left, Right, Up};
        let count = std::mem::take(&mut self.count);
        match (pending, key.code) {
            (Pending::CtrlW, key @ (Char('h' | 'j' | 'k' | 'l') | Left | Right | Up | Down)) => {
                self.focus_toward(key)
            }
            (Pending::CtrlW, Char('w')) => self.focus_next(),
            (Pending::CtrlW, Char('N')) => self.enter_normal(),
            (Pending::CtrlW, Char(':')) => self.line = Some((':', String::new())),
            (Pending::CtrlW, Char('g')) => self.pending = Some(Pending::G),
            (Pending::CtrlW, Char('"')) => self.pending = Some(Pending::Register),
            (Pending::Register, _) => self.put(),
            (Pending::Y, Char('y')) => {
                self.visual = Some(self.windows[self.focus].row);
                self.yank();
            }
            (Pending::G, Char('t')) if count > 0 => self.go_to_session(count),
            (Pending::G, Char('t')) => self.cycle_session(1),
            (Pending::G, Char('T')) => self.cycle_session(-(count.max(1) as isize)),
            (Pending::G, KeyCode::Char('g')) if count == 0 => self.motion(Motion::Row(0)),
            (Pending::G, KeyCode::Char('g')) => self.go_to(count),
            (Pending::Place, Char(c @ ('t' | 'z' | 'b'))) => {
                self.motion(Motion::Place("tzb".find(c).unwrap_or(0)))
            }
            (Pending::Close, Char('Z' | 'Q')) => self.close_view(),
            (Pending::Next(forward), Char('c')) => self.next_hunk(forward),
            (Pending::Next(forward), Char('f')) => self.next_file(forward),
            // A key that completes nothing is dropped.
            _ => {}
        }
    }

    fn on_normal(&mut self, key: KeyEvent) {
        let height = self.windows[self.focus].area.height as isize;
        let half = (height / 2).max(1);
        let count = std::mem::take(&mut self.count);
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            let rows = match key.code {
                KeyCode::Char('w') => return self.pending = Some(Pending::CtrlW),
                KeyCode::Char('d') => half,
                KeyCode::Char('u') => -half,
                KeyCode::Char('f') => height,
                // A page up.
                KeyCode::Char('b') => -height,
                KeyCode::Char('e') => 1,
                KeyCode::Char('y') => -1,
                _ => return,
            };
            return self.motion(Motion::Scroll(rows, rows.abs() > 1));
        }
        // In the session tabs, left and right go from tab to tab.
        if self.focus == TOP {
            let window = &mut self.windows[TOP];
            match key.code {
                KeyCode::Char('h') | KeyCode::Left => {
                    return window.col = self.tabs.step(window.col, false);
                }
                KeyCode::Char('l') | KeyCode::Right => {
                    return window.col = self.tabs.step(window.col, true);
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Char('V') if self.focus == MAIN => self.toggle_visual(),
            KeyCode::Esc => self.visual = None,
            KeyCode::Char('y') if self.visual.is_some() => self.yank(),
            KeyCode::Char('y') if self.focus == MAIN => self.pending = Some(Pending::Y),
            KeyCode::Char('p') => self.put(),
            // A number before a key; `0` alone is the start of the line.
            KeyCode::Char(c @ '0'..='9') if c != '0' || count > 0 => {
                self.count = count.saturating_mul(10) + (c as usize - '0' as usize);
            }
            KeyCode::Char('j') | KeyCode::Down => self.motion(Motion::Down(count.max(1))),
            KeyCode::Char('k') | KeyCode::Up => self.motion(Motion::Up(count.max(1))),
            KeyCode::PageDown => self.motion(Motion::Scroll(height, true)),
            KeyCode::PageUp => self.motion(Motion::Scroll(-height, true)),
            KeyCode::Char(c @ ('H' | 'M' | 'L')) => {
                self.motion(Motion::Screen("HML".find(c).unwrap_or(0)))
            }
            KeyCode::Char('z') => self.pending = Some(Pending::Place),
            KeyCode::Char('Z') => self.pending = Some(Pending::Close),
            KeyCode::Char(c @ (']' | '[')) => self.pending = Some(Pending::Next(c == ']')),
            KeyCode::Char('%') if count > 0 => {
                let rows = self
                    .shown(self.focus)
                    .map_or(0, |buffer| buffer.line_count());
                self.motion(Motion::Row(rows * count.min(100) / 100));
            }
            KeyCode::Char(c @ ('/' | '?' | ':')) => self.line = Some((c, String::new())),
            KeyCode::Char('n') => self.find(true),
            KeyCode::Char('N') => self.find(false),
            KeyCode::Char('h') | KeyCode::Left => self.motion(Motion::Left),
            KeyCode::Char('l') | KeyCode::Right => self.motion(Motion::Right),
            KeyCode::Char(c @ ('w' | 'b' | 'e')) => self.motion(Motion::Word(c)),
            KeyCode::Char('0') => self.motion(Motion::LineStart),
            KeyCode::Char('$') => self.motion(Motion::LineEnd),
            KeyCode::Char('G') => self.go_to(count),
            KeyCode::Char('g') => (self.count, self.pending) = (count, Some(Pending::G)),
            // Back to typing, where there is a session to type in.
            KeyCode::Char('i' | 'a') if self.focus == MAIN && self.visual.is_none() => {
                match self.view {
                    None => self.windows[MAIN].insert = true,
                    Some(_) => {
                        self.message = "This is for reading: :e opens it in your editor".into()
                    }
                }
            }
            KeyCode::Enter => self.open_under_cursor(),
            KeyCode::Char('-') => self.tree_up(),
            _ => {}
        }
    }

    /// Whether the cursor is in the list of files.
    fn in_files(&self) -> bool {
        self.focus == SIDE && self.side == Side::Files
    }

    /// Act on the row under the cursor: a directory opens or closes, a file
    /// is shown, a change shows its diff, a tab shows its session.
    fn open_under_cursor(&mut self) {
        let Window { row, col, .. } = self.windows[self.focus];
        match self.focus {
            SIDE if self.in_files() => {
                let Some(entry) = self.tree.entry(row) else {
                    return;
                };
                let path = entry.path.clone();
                if entry.is_dir {
                    self.tree.toggle(&path);
                } else {
                    self.open_file(&path);
                }
            }
            SIDE => self.show_diff(row),
            TOP => match self.tabs.tab_at(col) {
                Tab::Session(terminal) => self.show_session(terminal),
                Tab::New => self.new_session(),
            },
            _ => {}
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
        if self.view.take().is_some() || self.current != terminal {
            self.reset_main(true);
        }
        self.current = terminal;
        self.focus = MAIN;
    }

    /// End the current session: its program is hung up on and its tab goes,
    /// leaving the one after it, or else before it. The last session takes
    /// vilu with it.
    fn close_session(&mut self) {
        let sessions = self.session_terminals();
        let Some(at) = sessions.iter().position(|&id| id == self.current) else {
            return;
        };
        self.remove_session(self.current);
        if let Some(&next) = sessions
            .get(at + 1)
            .or(at.checked_sub(1).map(|i| &sessions[i]))
        {
            self.show_session(next);
        }
    }

    /// Start another session, in the directory the tree shows.
    fn new_session(&mut self) {
        self.new_session_in(self.tree.root.clone());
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

    /// Ask for the file under the cursor to be opened in the user's editor:
    /// in a file or diff at the cursor's line, from a list at its top.
    fn edit_under_cursor(&mut self) {
        let row = self.windows[self.focus].row;
        let target = match (self.focus, &self.view) {
            (MAIN, Some(View::File(file))) => Some((file.path().to_path_buf(), row + 1)),
            (MAIN, Some(View::Diff(diff, root))) => {
                Some((root.join(&diff.file.path), diff.line_at(row)))
            }
            (SIDE, _) if self.in_files() => self
                .tree
                .entry(row)
                .filter(|entry| !entry.is_dir)
                .map(|entry| (entry.path.clone(), 1)),
            (SIDE, _) => {
                let root = self.changes.git.as_ref().map(|git| &git.root);
                let change = self.changes.change(row);
                root.zip(change)
                    .map(|(root, change)| (root.join(&change.path), 1))
            }
            _ => None,
        };
        if let Some((path, line)) = target {
            self.edit_file(path, line);
        }
    }

    fn edit_file(&mut self, path: PathBuf, line: usize) {
        // A file that was deleted has nothing to edit.
        if !path.is_file() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            return self.message = format!("{name} is not there to edit");
        }
        self.edit = Some((path, line));
    }

    /// Ask which directory to start a session in, beginning from the one
    /// under the cursor in the files, or else where the current session is.
    fn ask_where(&mut self) {
        let saved = self.session(self.current).map(|s| s.saved.dir.clone());
        let here = self.folder_under_cursor();
        let dir = here.or_else(|| self.shell().and_then(Shell::cwd)).or(saved);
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
        self.sessions.push(Session { shell, saved });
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
    fn show_diff(&mut self, row: usize) {
        let change = self.changes.git.as_ref().and_then(|git| {
            let change = self.changes.change(row)?.clone();
            Some((git.root.clone(), change, git.against.clone()))
        });
        let Some((root, file, against)) = change else {
            return;
        };
        let diff = Diff::new(file.clone(), git::diff(&root, &file, against.as_deref()));
        // Reading starts at the first change, wherever in the file it is.
        let start = diff.first_change();
        self.show_view(View::Diff(diff, root), start);
    }

    /// Put away the file or diff being looked at, from it or from the list
    /// it was picked in; the main window goes back to the session. With
    /// nothing to put away, quit, as vim does when its last window closes:
    /// the sessions come back next time.
    fn close_view(&mut self) {
        if self.focus != TOP && self.view.take().is_some() {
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

    /// Keys while a search or a command is being typed on the bottom row.
    fn on_line(&mut self, key: KeyEvent) {
        let Some((kind, mut text)) = self.line.take() else {
            return;
        };
        match key.code {
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => text.push(c),
            KeyCode::Backspace if !text.is_empty() => drop(text.pop()),
            KeyCode::Enter if kind == ':' => return self.command(text.trim()),
            // With nothing typed, the last search again.
            KeyCode::Enter => {
                if !text.is_empty() {
                    self.search.0 = text;
                }
                self.search.1 = kind == '?';
                return self.find(true);
            }
            // Esc, or Backspace on nothing, gives up.
            KeyCode::Esc | KeyCode::Backspace => return,
            _ => {}
        }
        self.line = Some((kind, text));
    }

    /// Run what was typed after `:`, of the little that has a meaning here.
    fn command(&mut self, text: &str) {
        match text {
            "q" | "q!" | "wq" | "x" => self.close_view(),
            "qa" | "qa!" => self.should_quit = true,
            "tabn" | "tabnext" => self.cycle_session(1),
            "tabp" | "tabprevious" => self.cycle_session(-1),
            "tabc" | "tabclose" => self.close_session(),
            "files" => self.show_in_side(Side::Files),
            "changes" => self.show_in_side(Side::Changes),
            "e" | "edit" => self.edit_under_cursor(),
            _ if text.starts_with("e ") || text.starts_with("edit ") => {
                let name = text.split_once(' ').map_or("", |(_, name)| name.trim());
                self.edit_file(self.tree.root.join(name), 1);
            }
            // Where to start it, asked in the box; a folder given is used as
            // it is, if it is one.
            "tabnew" => self.ask_where(),
            _ if text.starts_with("tabnew ") => {
                self.ask_where();
                if let Some(prompt) = &mut self.prompt {
                    prompt.clear();
                    prompt.insert(text["tabnew ".len()..].trim());
                    if let Some(dir) = prompt.dir() {
                        self.prompt = None;
                        self.new_session_in(dir);
                    }
                }
            }
            _ => match text.parse() {
                Ok(line) => self.go_to(line),
                Err(_) => self.message = format!("Not an editor command: {text}"),
            },
        }
    }

    /// Go to the next row that has what was last searched for, or with
    /// `onward` false the one before, round the ends. Capitals in it must
    /// match; without any, either case does.
    fn find(&mut self, onward: bool) {
        let (pattern, back) = &self.search;
        let Some(buffer) = self.shown(self.focus).filter(|_| !pattern.is_empty()) else {
            return;
        };
        let (forward, fold) = (onward != *back, !pattern.contains(char::is_uppercase));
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
            Some((at, Line::from(&text[..byte]).width()))
        });
        match found {
            Some(at) => (self.windows[self.focus].row, self.windows[self.focus].col) = at,
            None => self.message = format!("Pattern not found: {}", self.search.0),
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
            *diff = new;
        }
    }

    /// Show a file's text in the main window, leaving the cursor in the
    /// tree to go on to another.
    fn open_file(&mut self, path: &Path) {
        match File::open(path) {
            Ok(file) => self.show_view(View::File(file), 0),
            Err(err) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.message = format!("Cannot open {name}: {err}");
            }
        }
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

    /// Move focus to the window on that side of this one, if it is on screen.
    /// The side column is right of the other two, which are one above the other.
    fn focus_toward(&mut self, key: KeyCode) {
        use KeyCode::{Char, Down, Left, Right, Up};
        let to = match (self.focus, key) {
            (MAIN | TOP, Char('l') | Right) => SIDE,
            (MAIN, Char('k') | Up) => TOP,
            (TOP, Char('j') | Down) | (SIDE, Char('h') | Left) => MAIN,
            _ => return,
        };
        if self.windows[to].is_visible() {
            self.focus = to;
            self.land();
        }
    }

    /// On arriving in the session tabs, start on the current session's tab.
    fn land(&mut self) {
        if self.focus == TOP {
            self.windows[TOP].col = self.tabs.current_col();
        }
    }

    /// Show the changes in the side column, or else the files.
    fn show_in_side(&mut self, side: Side) {
        if self.side != side {
            self.side = side;
            let window = &mut self.windows[SIDE];
            (window.row, window.col, window.top) = (0, 0, 0);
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
        let mut out = app.on_key(ctrl(ESCAPE));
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
    fn tabnew_in_the_tree_starts_from_the_directory_under_the_cursor() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-session")).unwrap();
        let mut app = app_running_sh(root.clone());
        escape(&mut app, "l");
        // Row 1 is `b/`; a file stands for the directory that holds it.
        feed(&mut app, "j:tabnew\n\n");
        assert_eq!(dir_of(&app, 1), root.join("b"));
        assert_eq!((app.focus, app.mode()), (MAIN, Mode::Terminal));
        assert_eq!(app.shell().unwrap().cwd(), Some(root.join("b")));
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh │ +");

        escape(&mut app, "l");
        feed(&mut app, "G:tabnew\n\n");
        assert_eq!(dir_of(&app, 2), root);
        assert_eq!(tabs(&app), " 1 shell │ 2 b: sh │ 3 sh │ +");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_prompt_takes_a_path_and_starts_a_session_there() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-prompt")).unwrap();
        let mut app = app_running_sh(root.clone());

        // It starts from the current session's directory and takes every key.
        assert!(escape(&mut app, ":tabnew\n").is_empty());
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
        assert_eq!(dir_of(&app, 1), root.join("b/d"));
        assert_eq!(tabs(&app), " 1 shell │ 2 d: sh │ +");

        // Esc gives up, back to the session.
        escape(&mut app, ":tabnew\n");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.prompt.is_none());
        assert_eq!(app.session_terminals().len(), 2);
        assert_eq!(feed(&mut app, "x"), b"x");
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
    fn tabclose_ends_the_current_session_and_its_program() {
        let root = std::fs::canonicalize(tree::tests::fixture("app-close")).unwrap();
        let mut app = app_running_sh(root.clone());
        // Started where the current one is, with Enter in the box.
        escape(&mut app, ":tabnew\n\n");
        escape(&mut app, ":tabnew\n\n");
        let pid = app.shell().unwrap().pid.unwrap();
        // A shell hung up on before it is ready to read can miss it, so the
        // test waits for its prompt.
        let ready = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !app.shell().unwrap().line_text(0).is_empty()
        });
        assert!(ready);
        let running = |pid: u32| {
            let ps = std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .unwrap();
            // A program that was hung up on lingers as a zombie until reaped.
            let state = String::from_utf8_lossy(&ps.stdout);
            ps.status.success() && !state.trim_start().starts_with('Z')
        };
        assert!(running(pid));

        // The last tab gives way to the one before it, a middle one to the next.
        escape(&mut app, ":tabc\n");
        assert_eq!(tabs(&app), " 1 shell │ 2 sh │ +");
        assert_eq!((app.shell().unwrap().id, app.mode()), (1, Mode::Terminal));
        let gone = (0..100).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            !running(pid)
        });
        assert!(gone);
        escape(&mut app, "N");
        feed(&mut app, "1gt");
        escape(&mut app, ":tabc\n");
        assert_eq!(
            (tabs(&app).as_str(), app.shell().unwrap().id),
            (" 1 sh │ +", 1)
        );
        assert!(!app.should_quit);

        escape(&mut app, ":tabclose\n");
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
    fn ctrl_w_and_ctrl_backslash_go_through_as_in_vim() {
        let mut app = app("");
        assert!(app.on_key(ctrl('w')).is_empty());
        assert_eq!(app.pending_mark(), Some("^W"));
        assert_eq!(feed(&mut app, "."), [0x17]);
        app.on_key(ctrl('w'));
        assert_eq!(app.on_key(ctrl('\\')), [0x1c]);
        assert_eq!(app.on_key(ctrl('\\')), b"");
        assert_eq!(feed(&mut app, "x"), b"\x1cx");
        assert_eq!(feed(&mut app, ":"), b":");
        app.on_key(ctrl('\\'));
        app.on_key(ctrl('n'));
        assert_eq!(app.mode(), Mode::Normal);
    }

    #[test]
    fn jk_leaves_typing_and_a_j_before_anything_else_goes_through() {
        let mut app = app("");
        assert_eq!(feed(&mut app, "jajjx"), b"jajjx");
        assert!(feed(&mut app, "j").is_empty());
        assert!(app.j_due().is_some());
        assert_eq!(app.send_j(), b"j");
        assert_eq!(feed(&mut app, "jjk"), b"j");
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
    fn yy_yanks_a_line_and_ctrl_w_quote_puts_it_while_typing() {
        let mut app = app("hello");
        escape(&mut app, "N");
        feed(&mut app, "p");
        assert_eq!(app.message, "Nothing in register \"");
        feed(&mut app, "yy");
        assert_eq!(
            (app.register.as_str(), app.message.as_str()),
            ("hello ", "1 line yanked")
        );
        feed(&mut app, "i");
        assert_eq!(escape(&mut app, "\"\""), b"");
        assert_eq!(app.mode(), Mode::Terminal);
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
        feed(&mut app, "w");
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
        // The file is in the main window; the cursor stays in the tree.
        assert_eq!((app.focus, app.view.is_some()), (1, true));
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
        feed(&mut app, "50%");
        assert_eq!(at(&app).0, 50);
        // Half a page and a page take the text along with the cursor.
        feed(&mut app, "gg");
        app.on_key(ctrl('d'));
        assert_eq!(at(&app), (2, 2));
        app.on_key(ctrl('f'));
        assert_eq!(at(&app), (6, 6));
        app.on_key(ctrl('b'));
        assert_eq!(at(&app), (2, 2));
        // A line at a time, the cursor stays until its row leaves the view.
        feed(&mut app, "j");
        app.on_key(ctrl('e'));
        assert_eq!(at(&app), (3, 3));
        app.on_key(ctrl('y'));
        assert_eq!(at(&app), (3, 2));
        // The rows in view, and the cursor's row put where it is wanted.
        feed(&mut app, "L");
        assert_eq!(at(&app), (5, 2));
        feed(&mut app, "zt");
        assert_eq!(at(&app), (5, 5));
        feed(&mut app, "zbH");
        assert_eq!(at(&app), (2, 2));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_search_goes_to_the_rows_that_match_and_round() {
        let (mut app, root) = reading_a_long_file("app-search");
        let row = |app: &App| app.windows[MAIN].row;
        feed(&mut app, "/LINE 9");
        assert_eq!(app.line, Some(('/', "LINE 9".into())));
        // A capital must match; without one either case does.
        feed(&mut app, "\n");
        assert_eq!(
            (row(&app), app.message.as_str()),
            (0, "Pattern not found: LINE 9")
        );
        feed(&mut app, "/ne 9\n");
        assert_eq!((row(&app), app.windows[MAIN].col), (8, 2));
        feed(&mut app, "n");
        assert_eq!(row(&app), 89);
        feed(&mut app, "nnN");
        assert_eq!(row(&app), 90);
        // Backwards, and round the top.
        feed(&mut app, "gg?100\n");
        assert_eq!(row(&app), 99);

        // In the tree the letters are a search too, not keys of its own.
        escape(&mut app, "l");
        feed(&mut app, "gg/deep\n");
        assert_eq!(tabs(&app), " 1 shell │ +");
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

        // Esc gives a command up.
        escape(&mut app, "N");
        feed(&mut app, ":qa");
        app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.line.is_none() && !app.should_quit);
        // With nothing left to close, `:q` quits, as from vim's last window;
        // so does `ZZ`, and from typing `Ctrl-w :q`.
        escape(&mut app, ":q\n");
        assert!(app.should_quit);
        app.should_quit = false;
        escape(&mut app, "NZZ");
        assert!(app.should_quit);
        std::fs::remove_dir_all(&root).unwrap();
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
        // A line number is of the file as it is now; a search reads both sides.
        feed(&mut app, "4G");
        assert_eq!(row(&app), 4);
        feed(&mut app, "/old\n");
        assert_eq!(row(&app), 1);

        // Past the last change is the next file, and there is none after it.
        let shown = |app: &App| match &app.view {
            Some(View::Diff(diff, _)) => diff.file.path.clone(),
            _ => String::new(),
        };
        feed(&mut app, "G]c");
        assert_eq!((shown(&app).as_str(), app.windows[SIDE].row), ("b.rs", 2));
        feed(&mut app, "]f");
        assert_eq!(
            (shown(&app).as_str(), app.message.as_str()),
            ("b.rs", "No more changes")
        );
        feed(&mut app, "[f");
        assert_eq!(shown(&app), "a.rs");
    }

    #[test]
    fn colon_e_asks_for_the_file_under_the_cursor_or_named_in_the_editor() {
        let root = tree::tests::fixture("app-edit");
        let mut app = app_in(root.clone());
        // From the tree, a file opens at its top, and a folder not at all.
        escape(&mut app, "l");
        feed(&mut app, "G:e\n");
        assert_eq!(app.edit.take(), Some((root.join("a.txt"), 1)));
        feed(&mut app, "gg:edit\n");
        assert_eq!(app.edit, None);

        // From a file being read, at the cursor's line.
        feed(&mut app, "G\n");
        escape(&mut app, "h");
        feed(&mut app, "j:e\n");
        assert_eq!(app.edit.take(), Some((root.join("a.txt"), 2)));
        // A file named, from the folder of the files.
        feed(&mut app, ":e b/c.txt\n");
        assert_eq!(app.edit.take(), Some((root.join("b/c.txt"), 1)));

        // A file that is gone is said to be.
        std::fs::remove_file(root.join("a.txt")).unwrap();
        feed(&mut app, ":e\n");
        assert_eq!(app.edit, None);
        assert_eq!(app.message, "a.txt is not there to edit");

        std::fs::remove_dir_all(&root).unwrap();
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
        app.on_key(ctrl(ESCAPE));
        std::thread::sleep(Duration::from_millis(50));
        assert!(app.pending_mark().is_some());
        feed(&mut app, "l");
        assert_eq!((app.focus, app.pending_mark()), (1, None));
        // Some terminals send `Ctrl-\` as `Ctrl-4`.
        escape(&mut app, "h");
        app.on_key(ctrl('4'));
        app.on_key(ctrl('n'));
        assert_eq!(app.mode(), Mode::Normal);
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
        assert_eq!(tabs(&app), " 1 shell │ +");

        add_session(&mut app, 5);
        assert_eq!(tabs(&app), " 1 shell │ 2 shell │ +");
        assert_eq!(
            (app.focus, app.view.is_none(), app.mode()),
            (0, true, Mode::Terminal)
        );
        assert_eq!(app.shell().unwrap().id, 5);

        // A session's tab carries the title its program sets.
        app.on_term_event(5, TermEvent::Title(" fix the bug ".into()));
        app.sync();
        assert_eq!(tabs(&app), " 1 shell │ 2 fix the bug │ +");

        // Up from the main window is the tab row, starting on the current tab.
        escape(&mut app, "k");
        assert_eq!((app.focus, app.mode()), (2, Mode::Normal));
        assert_eq!(app.windows[2].col, 11);
        // `h` and `l` go from tab to tab; Enter shows the session under the cursor.
        feed(&mut app, "lh");
        assert_eq!(app.windows[2].col, 11);
        feed(&mut app, "hh\n");
        assert_eq!(
            (app.focus, app.view.is_none(), app.mode()),
            (0, true, Mode::Terminal)
        );
        assert_eq!(app.shell().unwrap().id, 0);
        assert_eq!(feed(&mut app, "x"), b"x");

        // Down from the tabs is the main window again.
        escape(&mut app, "k");
        escape(&mut app, "j");
        assert_eq!(app.focus, 0);
    }

    #[test]
    fn gt_and_gt_go_from_session_to_session_as_from_tab_to_tab() {
        let mut app = app("");
        add_session(&mut app, 5);
        add_session(&mut app, 6);
        let current = |app: &App| app.shell().unwrap().id;
        app.show_session(0);

        // While typing, after the escape key, as in a terminal in vim.
        escape(&mut app, "gt");
        assert_eq!((current(&app), app.mode()), (5, Mode::Terminal));
        escape(&mut app, "gt");
        escape(&mut app, "gt");
        assert_eq!(current(&app), 0);
        escape(&mut app, "gT");
        assert_eq!(current(&app), 6);
        // In Normal mode, with a count for which tab.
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
    fn qa_quits_with_the_sessions_still_open() {
        let mut app = app("");
        add_session(&mut app, 5);

        escape(&mut app, ":qa\n");
        assert!(app.should_quit);
        assert_eq!(tabs(&app), " 1 shell │ 2 shell │ +");
    }

    #[test]
    fn a_session_that_ends_leaves_the_tabs_and_the_last_one_ends_the_app() {
        let mut app = app("");
        add_session(&mut app, 5);

        app.on_term_event(5, TermEvent::Exit);
        assert_eq!(tabs(&app), " 1 shell │ +");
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
        // The diff is in the main window; the cursor stays in the list.
        assert_eq!((app.focus, app.view.is_some()), (1, true));
        assert_eq!(main_row(&app, 0).0, "? b.txt");
        assert_eq!(app.diff_shown().unwrap().1, file('?', "b.txt"));
        assert!(app.diff_is_plain());

        // Another file takes its place, and fresh lines replace old ones.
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
}

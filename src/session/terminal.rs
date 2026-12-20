//! The pseudo-terminal an agent runs in, and the screen it has drawn there.
//!
//! The agent writes escape codes as if it had a whole screen; an emulator in
//! memory runs them on a grid of its own, and drawing copies that grid into
//! an area of a window.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::PathBuf,
    sync::Arc,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Grid},
    index::{Column, Line},
    sync::FairMutex,
    term::{
        Config, MIN_COLUMNS, MIN_SCREEN_LINES, TermMode,
        cell::{Cell, Flags},
    },
    tty,
    vte::ansi::{Color as TermColor, NamedColor},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
};
use tokio::sync::mpsc;

use crate::app::State;

/// What every terminal says, tagged with the terminal's id: its screen
/// changed, its program asks something, or its program ended.
pub type Events = mpsc::UnboundedSender<(usize, Event)>;

#[derive(Clone)]
struct Proxy {
    id: usize,
    events: Events,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let _ = self.events.send((self.id, event));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// No smaller than the emulator can be: narrower than a wide
    /// character, it never finishes fitting a line that has one.
    fn least(self) -> Size {
        Size {
            cols: self.cols.max(MIN_COLUMNS as u16),
            rows: self.rows.max(MIN_SCREEN_LINES as u16),
        }
    }

    fn window(self) -> WindowSize {
        WindowSize {
            num_cols: self.cols,
            num_lines: self.rows,
            cell_width: 1,
            cell_height: 1,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows.into()
    }

    fn screen_lines(&self) -> usize {
        self.rows.into()
    }

    fn columns(&self) -> usize {
        self.cols.into()
    }
}

pub struct Terminal {
    term: Arc<FairMutex<Term<Proxy>>>,
    /// To the thread that reads and writes the pty. `None` for a terminal
    /// with no program behind it, in tests.
    sender: Option<EventLoopSender>,
    size: Size,
    /// The program's process.
    pid: Option<u32>,
    /// The pty, to ask who is in front in it.
    pty: Option<File>,
    /// What its program last said in passing, out of the parser's sight.
    told: Arc<FairMutex<Told>>,
}

/// What a program says in OSCs the parser drops, kept till it is asked.
#[derive(Default)]
struct Told {
    /// The folder its shell is in, with OSC 7.
    folder: Option<PathBuf>,
    /// What its progress bar said last, with OSC 9;4; taken when read.
    progress: Option<State>,
    /// What it reported of itself with OSC 7501 since last read, in order.
    reports: Vec<Report>,
}

/// What a program reports of itself with OSC 7501, Rex's program status
/// protocol: `7501;state=S:kind=K:msg=M`, its message in base64. Working
/// and blocked are working and waiting; done and error are done; idle and
/// clear are neither, and call for no one.
#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub state: Option<State>,
    /// Its message, or why it waits, or that it failed.
    pub said: Option<String>,
}

impl Terminal {
    /// The folder the program is in now, as a shell is after `cd`: where
    /// the system says, on systems that say, or else where the shell last
    /// said with OSC 7.
    /// What the program's progress bar said since this was last asked.
    pub fn progress(&self) -> Option<State> {
        self.told.lock().progress.take()
    }

    /// What the program reported of itself since this was last asked.
    pub fn reports(&self) -> Vec<Report> {
        std::mem::take(&mut self.told.lock().reports)
    }

    /// Whether a program other than the shell runs in front in it, as an
    /// agent does: the shell is in front only at its prompt.
    pub fn busy(&self) -> bool {
        let (Some(pid), Some(pty)) = (self.pid, &self.pty) else {
            return false;
        };
        rustix::termios::tcgetpgrp(pty)
            .is_ok_and(|front| front.as_raw_nonzero().get() as u32 != pid)
    }

    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = self.pid?;
        folder_of(pid).or_else(|| self.told.lock().folder.clone())
    }

    /// Run `program` with `args` in a new terminal, in `cwd`, with `env`
    /// added to its environment. What it says arrives on `events` under
    /// `id`.
    pub fn spawn(
        id: usize,
        size: Size,
        (program, args): (String, Vec<String>),
        cwd: Option<PathBuf>,
        env: Vec<(String, String)>,
        events: Events,
    ) -> io::Result<Terminal> {
        let size = size.least();
        let proxy = Proxy { id, events };
        let options = tty::Options {
            shell: Some(tty::Shell::new(program, args)),
            working_directory: cwd,
            env: HashMap::from([
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ])
            .into_iter()
            .chain(env)
            .collect(),
            ..tty::Options::default()
        };
        let pty = tty::new(&options, size.window(), 0)?;
        let pid = pty.child().id();
        let front = pty.file().try_clone()?;
        let told = Arc::new(FairMutex::new(Told::default()));
        let pty = Heard::new(pty, proxy.clone(), told.clone())?;
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            proxy.clone(),
        )));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        Ok(Terminal {
            term,
            sender: Some(sender),
            size,
            pid: Some(pid),
            pty: Some(front),
            told,
        })
    }

    /// A terminal showing `output`, with no program behind it.
    #[cfg(test)]
    pub fn showing(size: Size, output: &str) -> Terminal {
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let proxy = Proxy {
            id: 0,
            events: mpsc::unbounded_channel().0,
        };
        let size = size.least();
        let mut term = Term::new(Config::default(), &size, proxy);
        Processor::<StdSyncHandler>::new().advance(&mut term, output.as_bytes());
        Terminal {
            term: Arc::new(FairMutex::new(term)),
            sender: None,
            size,
            pid: None,
            pty: None,
            told: Arc::new(FairMutex::new(Told::default())),
        }
    }

    /// Bytes for the program, as if typed.
    pub fn write(&self, bytes: Vec<u8>) {
        if let Some(sender) = &self.sender
            && !bytes.is_empty()
        {
            let _ = sender.send(Msg::Input(bytes.into()));
        }
    }

    /// The program has the whole screen (vim, less, an agent's full view):
    /// what is off it is the program's own, and nothing scrolls into history.
    pub fn full_screen(&self) -> bool {
        self.term.lock().mode().contains(TermMode::ALT_SCREEN)
    }

    pub fn key(&self, key: KeyEvent) {
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        self.write(encode(key, app_cursor));
    }

    /// Text pasted: marked as a paste for a program that asked for that, so
    /// it isn't run line by line.
    /// Whether its program takes a paste as one, and not as keys typed: a
    /// program that reads prompts does, once it is ready to.
    pub fn takes_paste(&self) -> bool {
        self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn paste(&self, text: &str) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = match bracketed {
            true => format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")),
            false => text.replace("\r\n", "\r").replace('\n', "\r"),
        };
        self.write(bytes.into_bytes());
    }

    pub fn resize(&mut self, size: Size) {
        if size.cols == 0 || size.rows == 0 {
            return;
        }
        let size = size.least();
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        if let Some(sender) = &self.sender {
            let _ = sender.send(Msg::Resize(size.window()));
        }
    }

    /// Answer what the emulator says on the program's behalf, such as the
    /// cursor position it was asked for. Whether the screen may have changed.
    pub fn answer(&self, event: Event) -> bool {
        match event {
            Event::PtyWrite(text) => self.write(text.into_bytes()),
            Event::ColorRequest(color, format) => {
                // The real terminal's colors are not known here: say dark.
                let level = if color == NamedColor::Foreground as usize {
                    0xd0
                } else {
                    0
                };
                let rgb = alacritty_terminal::vte::ansi::Rgb {
                    r: level,
                    g: level,
                    b: level,
                };
                self.write(format(rgb).into_bytes());
            }
            Event::TextAreaSizeRequest(format) => {
                self.write(format(self.size.window()).into_bytes());
            }
            Event::Wakeup | Event::Title(_) | Event::ResetTitle => return true,
            _ => {}
        }
        false
    }

    /// Copy the screen into `area`, from its top-left corner. Where the
    /// terminal's own cursor is in `area`, if it shows one there.
    pub fn draw(&self, buf: &mut Buffer, area: Rect) -> Option<Position> {
        let term = self.term.lock();
        let grid = term.grid();
        let (cols, rows) = paint(grid, buf, area, 0);
        let point = grid.cursor.point;
        let shown = term.mode().contains(TermMode::SHOW_CURSOR);
        let (row, col) = (usize::try_from(point.line.0).ok()?, point.column.0);
        (shown && row < rows && col < cols)
            .then(|| Position::new(area.x + col as u16, area.y + row as u16))
    }

    /// Its lines, to read as a buffer: what scrolled off the top, oldest
    /// first, then the screen. A line keeps its row as more scroll off.
    pub fn line_count(&self) -> usize {
        let term = self.term.lock();
        let grid = term.grid();
        grid.history_size() + grid.screen_lines()
    }

    /// The text of row `row`, without trailing blanks.
    pub fn line_text(&self, row: usize) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let Some(line) = line_at(grid, row) else {
            return String::new();
        };
        let line = &grid[line];
        let text: String = (0..grid.columns())
            .map(|col| &line[Column(col)])
            .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER))
            .map(|cell| blank_tab(cell.c))
            .collect();
        text.trim_end().to_string()
    }

    /// Paint rows `top..` into `area`.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let first = top as i32 - grid.history_size() as i32;
        paint(grid, buf, area, first);
    }

    /// The row and column of its cursor, counted as `line_text` counts, and
    /// the row the screen starts on.
    pub fn cursor(&self) -> (usize, usize, usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let point = grid.cursor.point;
        let history = grid.history_size();
        let row = (history as i32 + point.line.0).max(0) as usize;
        (row, point.column.0, history)
    }
}

/// The grid's line on buffer row `row`, if there is one.
fn line_at(grid: &Grid<Cell>, row: usize) -> Option<Line> {
    let line = row as i32 - grid.history_size() as i32;
    (line < grid.screen_lines() as i32).then_some(Line(line))
}

/// A cell's character, with a tab as a space: the grid keeps a tab in the
/// cell it started from, but written out it would move the real cursor.
fn blank_tab(c: char) -> char {
    if c == '\t' { ' ' } else { c }
}

/// Copy the grid's lines from `first` on, cell by cell, into `area`; the
/// columns and rows that fit.
fn paint(grid: &Grid<Cell>, buf: &mut Buffer, area: Rect, first: i32) -> (usize, usize) {
    let cols = grid.columns().min(area.width.into());
    let last = grid.screen_lines() as i32;
    let rows = ((last - first).max(0) as usize).min(area.height.into());
    let mut symbol = String::new();
    for row in 0..rows {
        let line = &grid[Line(first + row as i32)];
        for col in 0..cols {
            let cell = &line[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            symbol.clear();
            symbol.push(blank_tab(cell.c));
            symbol.extend(cell.zerowidth().into_iter().flatten());
            buf[(area.x + col as u16, area.y + row as u16)]
                .set_symbol(&symbol)
                .set_style(style(cell.fg, cell.bg, cell.flags));
        }
    }
    (cols, rows)
}

/// A program's pty, with an ear on what it prints: the notifications that
/// terminals show (OSC 9, 777 and 99), which the parser drops, are heard
/// here and told as the bell, which is what they ask for: attention. So are
/// a shell's folder (OSC 7) and a progress bar (OSC 9;4).
struct Heard {
    pty: tty::Pty,
    reader: Listening,
}

struct Listening {
    file: File,
    osc: Osc,
    proxy: Proxy,
    told: Arc<FairMutex<Told>>,
}

impl Heard {
    fn new(pty: tty::Pty, proxy: Proxy, told: Arc<FairMutex<Told>>) -> io::Result<Heard> {
        let file = pty.file().try_clone()?;
        let reader = Listening {
            file,
            osc: Osc::default(),
            proxy,
            told,
        };
        Ok(Heard { pty, reader })
    }
}

impl Read for Listening {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buf)?;
        for &byte in &buf[..read] {
            match self.osc.feed(byte) {
                Some(Said::Notice) => self.proxy.send_event(Event::Bell),
                Some(Said::Folder(folder)) => self.told.lock().folder = Some(folder),
                Some(Said::Progress(state)) => self.told.lock().progress = Some(state),
                Some(Said::Status(report)) => self.told.lock().reports.push(report),
                // Yes, as Rex answers: this terminal hears it.
                Some(Said::Asked) => self
                    .proxy
                    .send_event(Event::PtyWrite("\x1b]7501;?\x1b\\".into())),
                None => {}
            }
        }
        Ok(read)
    }
}

impl tty::EventedReadWrite for Heard {
    type Reader = Listening;
    type Writer = File;

    unsafe fn register(
        &mut self,
        poller: &Arc<polling::Poller>,
        event: polling::Event,
        mode: polling::PollMode,
    ) -> io::Result<()> {
        // SAFETY: the pty registered is this one's own, and lives as long.
        unsafe { self.pty.register(poller, event, mode) }
    }

    fn reregister(
        &mut self,
        poller: &Arc<polling::Poller>,
        event: polling::Event,
        mode: polling::PollMode,
    ) -> io::Result<()> {
        self.pty.reregister(poller, event, mode)
    }

    fn deregister(&mut self, poller: &Arc<polling::Poller>) -> io::Result<()> {
        self.pty.deregister(poller)
    }

    fn reader(&mut self) -> &mut Listening {
        &mut self.reader
    }

    fn writer(&mut self) -> &mut File {
        self.pty.writer()
    }
}

impl tty::EventedPty for Heard {
    fn next_child_event(&mut self) -> Option<tty::ChildEvent> {
        self.pty.next_child_event()
    }
}

impl alacritty_terminal::event::OnResize for Heard {
    fn on_resize(&mut self, size: WindowSize) {
        self.pty.on_resize(size);
    }
}

/// Where in an operating system command (`ESC ] ... BEL` or `ESC ] ... ESC \`)
/// the output is, with the start of what it says.
#[derive(Default)]
struct Osc {
    state: OscState,
    said: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum OscState {
    #[default]
    Ground,
    Escape,
    Body,
    BodyEscape,
}

impl Osc {
    /// Take the next byte; whether it ended a notification.
    fn feed(&mut self, byte: u8) -> Option<Said> {
        use OscState::*;
        let (state, ended) = match (self.state, byte) {
            (Body, 0x07) => (Ground, true),
            (Body, 0x1b) => (BodyEscape, false),
            (Body, _) => {
                // Its start is all that tells what it is.
                if self.said.len() < 4096 {
                    self.said.push(byte);
                }
                (Body, false)
            }
            (BodyEscape, b'\\') => (Ground, true),
            (Escape | BodyEscape, b']') => {
                self.said.clear();
                (Body, false)
            }
            (_, 0x1b) => (Escape, false),
            _ => (Ground, false),
        };
        self.state = state;
        if !ended {
            return None;
        }
        match () {
            _ if notifies(&self.said) => Some(Said::Notice),
            _ if self.said == b"7501;?" => Some(Said::Asked),
            _ => folder(&self.said)
                .map(Said::Folder)
                .or_else(|| status(&self.said).map(Said::Status))
                .or_else(|| progress(&self.said).map(Said::Progress)),
        }
    }
}

/// What an OSC said that is heard here.
#[derive(Debug, PartialEq)]
enum Said {
    /// Asks for attention.
    Notice,
    /// The shell is in this folder: OSC 7.
    Folder(PathBuf),
    /// What its progress bar says the program is doing: OSC 9;4.
    Progress(State),
    /// What the program reports of itself: OSC 7501.
    Status(Report),
    /// Whether this terminal hears OSC 7501: `7501;?`.
    Asked,
}

/// A report in OSC 7501's `7501;state=S:kind=K:msg=M`. Only the program's
/// own: one with an `id` speaks for something under it, such as a subagent.
fn status(said: &[u8]) -> Option<Report> {
    let said = std::str::from_utf8(said.strip_prefix(b"7501;")?).ok()?;
    let (mut state, mut kind, mut msg) = (None, None, None);
    for pair in said.split(':') {
        let Some(pair) = pair.split_once('=') else {
            continue;
        };
        match pair {
            ("state", value) => state = Some(value),
            ("kind", value) => kind = Some(value),
            ("msg", value) => msg = base64(value),
            ("id", _) => return None,
            _ => {}
        }
    }
    let (state, said) = match state? {
        "working" => (Some(State::Working), msg),
        "blocked" => (
            Some(State::Waiting),
            msg.or(kind.map(|kind| format!("{kind} asked"))),
        ),
        "done" => (Some(State::Done), msg),
        "error" => (
            Some(State::Done),
            Some(msg.map_or("failed".into(), |msg| format!("failed: {msg}"))),
        ),
        "idle" => (None, msg),
        "clear" => (None, None),
        _ => return None,
    };
    Some(Report { state, said })
}

/// Base64 text, its padding optional; none if it is not, or holds a
/// control character, which would be typed to the screen.
fn base64(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0);
    for byte in text.trim_end_matches('=').bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

/// ConEmu's progress bar, `9;4;st;pr`, as Windows Terminal, Ghostty and
/// others read it: 0 gone, 1 a share done, 2 an error, 3 busy without a
/// share, 4 paused. There is no waiting for you in it but paused.
fn progress(said: &[u8]) -> Option<State> {
    let rest = said.strip_prefix(b"9;4;")?;
    match rest.first()? {
        b'0' | b'2' => Some(State::Done),
        b'1' | b'3' => Some(State::Working),
        b'4' => Some(State::Waiting),
        _ => None,
    }
}

/// The folder in OSC 7's `7;file://host/path`, its path percent-encoded,
/// or in kitty's `7;kitty-shell-cwd://host/path`, which is not.
fn folder(said: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let said = said.strip_prefix(b"7;")?;
    let (rest, encoded) = match said.strip_prefix(b"file://") {
        Some(rest) => (rest, true),
        None => (said.strip_prefix(b"kitty-shell-cwd://")?, false),
    };
    let path = &rest[rest.iter().position(|&b| b == b'/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let mut at = 0;
    while at < path.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        match (
            path[at],
            path.get(at + 1).copied().and_then(hex),
            path.get(at + 2).copied().and_then(hex),
        ) {
            (b'%', Some(high), Some(low)) if encoded => {
                bytes.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, ..) => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)))
}

/// Whether an OSC saying `said` asks to notify: 9 (iTerm2), 777 (rxvt,
/// Ghostty) or 99 (kitty). Not ConEmu's commands under 9, such as `9;4`, a
/// progress bar, whose first part is a number.
fn notifies(said: &[u8]) -> bool {
    let command = |after: &[u8]| {
        let number = after.iter().take_while(|b| b.is_ascii_digit()).count();
        number > 0 && matches!(after.get(number), Some(b';') | None)
    };
    match said {
        [b'9', b';', rest @ ..] => !command(rest),
        _ => said.starts_with(b"777;notify;") || said.starts_with(b"99;"),
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

fn style(fg: TermColor, bg: TermColor, flags: Flags) -> Style {
    let mut style = Style::new().fg(color(fg)).bg(color(bg));
    for (flag, modifier) in [
        (Flags::BOLD, Modifier::BOLD),
        (Flags::DIM, Modifier::DIM),
        (Flags::ITALIC, Modifier::ITALIC),
        (Flags::ALL_UNDERLINES, Modifier::UNDERLINED),
        (Flags::INVERSE, Modifier::REVERSED),
        (Flags::HIDDEN, Modifier::HIDDEN),
        (Flags::STRIKEOUT, Modifier::CROSSED_OUT),
    ] {
        if flags.intersects(flag) {
            style = style.add_modifier(modifier);
        }
    }
    style
}

fn color(color: TermColor) -> Color {
    match color {
        TermColor::Spec(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
        TermColor::Indexed(index) => Color::Indexed(index),
        TermColor::Named(named) => match named {
            NamedColor::Black | NamedColor::DimBlack => Color::Black,
            NamedColor::Red | NamedColor::DimRed => Color::Red,
            NamedColor::Green | NamedColor::DimGreen => Color::Green,
            NamedColor::Yellow | NamedColor::DimYellow => Color::Yellow,
            NamedColor::Blue | NamedColor::DimBlue => Color::Blue,
            NamedColor::Magenta | NamedColor::DimMagenta => Color::Magenta,
            NamedColor::Cyan | NamedColor::DimCyan => Color::Cyan,
            NamedColor::White | NamedColor::DimWhite => Color::Gray,
            NamedColor::BrightBlack => Color::DarkGray,
            NamedColor::BrightRed => Color::LightRed,
            NamedColor::BrightGreen => Color::LightGreen,
            NamedColor::BrightYellow => Color::LightYellow,
            NamedColor::BrightBlue => Color::LightBlue,
            NamedColor::BrightMagenta => Color::LightMagenta,
            NamedColor::BrightCyan => Color::LightCyan,
            NamedColor::BrightWhite => Color::White,
            // The real terminal's own default colors.
            _ => Color::Reset,
        },
    }
}

/// The bytes a terminal sends its program for a key. `app_cursor` is the
/// program's application-cursor-keys mode.
fn encode(key: KeyEvent, app_cursor: bool) -> Vec<u8> {
    let mods = key.modifiers;
    let ctrl = mods.contains(KeyModifiers::CONTROL);
    let alt = mods.contains(KeyModifiers::ALT);
    // xterm's modifier parameter: 1 + shift(1) + alt(2) + ctrl(4).
    let param = 1 + mods.contains(KeyModifiers::SHIFT) as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    match key.code {
        KeyCode::Char(c) => {
            let mut out = Vec::new();
            if alt {
                out.push(0x1b);
            }
            match ctrl.then(|| control_byte(c)).flatten() {
                Some(byte) => out.push(byte),
                None => out.extend(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
            out
        }
        KeyCode::Enter => prefixed(alt, b'\r'),
        KeyCode::Tab => prefixed(alt, b'\t'),
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Esc => prefixed(alt, 0x1b),
        KeyCode::Backspace => prefixed(alt, if ctrl { 0x08 } else { 0x7f }),
        KeyCode::Up => cursor_key(b'A', param, app_cursor),
        KeyCode::Down => cursor_key(b'B', param, app_cursor),
        KeyCode::Right => cursor_key(b'C', param, app_cursor),
        KeyCode::Left => cursor_key(b'D', param, app_cursor),
        KeyCode::Home => cursor_key(b'H', param, app_cursor),
        KeyCode::End => cursor_key(b'F', param, app_cursor),
        KeyCode::Insert => tilde_key(2, param),
        KeyCode::Delete => tilde_key(3, param),
        KeyCode::PageUp => tilde_key(5, param),
        KeyCode::PageDown => tilde_key(6, param),
        // F1 to F4 are sent like cursor keys in application mode.
        KeyCode::F(n @ 1..=4) => cursor_key(b"PQRS"[usize::from(n) - 1], param, true),
        KeyCode::F(n @ 5..=12) => {
            tilde_key([15, 17, 18, 19, 20, 21, 23, 24][usize::from(n) - 5], param)
        }
        _ => Vec::new(),
    }
}

fn control_byte(c: char) -> Option<u8> {
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        'A'..='Z' => Some(c as u8 - b'A' + 1),
        ' ' | '@' | '2' => Some(0x00),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '7' | '/' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

fn prefixed(alt: bool, byte: u8) -> Vec<u8> {
    if alt { vec![0x1b, byte] } else { vec![byte] }
}

fn cursor_key(letter: u8, param: u8, app_cursor: bool) -> Vec<u8> {
    if param != 1 {
        format!("\x1b[1;{param}{}", letter as char).into_bytes()
    } else if app_cursor {
        vec![0x1b, b'O', letter]
    } else {
        vec![0x1b, b'[', letter]
    }
}

fn tilde_key(code: u8, param: u8) -> Vec<u8> {
    if param == 1 {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{param}~").into_bytes()
    }
}

/// The folder process `pid` is in: Linux says in /proc, macOS when asked.
#[cfg(not(target_os = "macos"))]
fn folder_of(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// The folder process `pid` is in: Linux says in /proc, macOS when asked.
#[cfg(target_os = "macos")]
fn folder_of(pid: u32) -> Option<PathBuf> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};
    let pid = libc::c_int::try_from(pid).ok()?;
    // SAFETY: the struct is plain data, valid zeroed; proc_pidinfo writes
    // at most `size` bytes of it, and the path it writes ends with a NUL,
    // within the struct, as it was zeroed.
    unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = libc::c_int::try_from(std::mem::size_of_val(&info)).ok()?;
        let buffer = (&raw mut info).cast();
        let got = libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, buffer, size);
        if got != size {
            return None;
        }
        let path = CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast());
        let path = std::ffi::OsStr::from_bytes(path.to_bytes());
        (!path.is_empty()).then(|| PathBuf::from(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_a_program_prints_is_heard_and_drawn() {
        use crate::chance::Chance;
        // What escapes are made of, and what is heard in them here.
        let parts: [&[u8]; 22] = [
            b"\x1b",
            b"]",
            b"[",
            b"\x07",
            b"\x1b\\",
            b";",
            b"?",
            b"7501",
            b"9;4;",
            b"7;",
            b"777;",
            b"file://",
            b"state=",
            b"working",
            b"=",
            b"1",
            b"99999999999",
            b"\r\n",
            b"m",
            b"H",
            "\u{6f22}\u{1f642}".as_bytes(),
            b"\xff\x80",
        ];
        for seed in 1..=300 {
            let mut chance = Chance::new(seed);
            let mut bytes = Vec::new();
            for _ in 0..chance.below(200) {
                match chance.one_in(3) {
                    true => bytes.push(chance.below(256) as u8),
                    false => bytes.extend_from_slice(chance.pick(&parts)),
                }
            }
            let mut osc = Osc::default();
            for &byte in &bytes {
                osc.feed(byte);
            }
            let size = *chance.pick(&[(80, 24), (10, 3), (2, 1), (1, 1)]);
            let size = Size {
                cols: size.0,
                rows: size.1,
            };
            let mut terminal = Terminal::showing(size, &String::from_utf8_lossy(&bytes));
            for (cols, rows) in [(3, 2), (1, 1), (120, 40)] {
                terminal.resize(Size { cols, rows });
                let area = Rect::new(0, 0, chance.below(130) as u16, chance.below(45) as u16);
                let mut buf = Buffer::empty(Rect::new(0, 0, 130, 45));
                terminal.draw(&mut buf, area);
                terminal.render(&mut buf, area, chance.below(terminal.line_count() + 2));
                for row in 0..terminal.line_count() + 2 {
                    terminal.line_text(row);
                }
                let _ = (terminal.cursor(), terminal.progress(), terminal.reports());
            }
        }
    }

    #[test]
    fn a_terminal_is_never_narrower_than_a_wide_character() {
        // One column wide, the emulator went on fitting this line for ever,
        // taking memory as it went.
        let mut terminal = Terminal::showing(Size { cols: 10, rows: 2 }, "a漢字🙂b");
        terminal.resize(Size { cols: 1, rows: 1 });
        assert_eq!(terminal.size, Size { cols: 2, rows: 1 });
        assert_eq!(terminal.line_text(0), "a");
        let narrow = Terminal::showing(Size { cols: 1, rows: 1 }, "漢");
        assert_eq!(narrow.size.cols, 2);
    }

    #[test]
    fn the_screen_is_copied_with_its_colors_and_cursor() {
        let size = Size { cols: 10, rows: 2 };
        let terminal = Terminal::showing(size, "\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3mx");
        let area = Rect::new(2, 1, 10, 2);
        let mut buf = Buffer::empty(Rect::new(0, 0, 12, 3));
        let cursor = terminal.draw(&mut buf, area);
        assert_eq!(buf[(2, 1)].symbol(), "r");
        assert_eq!(buf[(2, 1)].fg, Color::Red);
        assert!(buf[(2, 1)].modifier.contains(Modifier::BOLD));
        assert_eq!(buf[(5, 1)].fg, Color::Reset);
        assert_eq!(buf[(6, 1)].fg, Color::Rgb(1, 2, 3));
        assert_eq!(cursor, Some(Position::new(7, 1)));
    }

    #[test]
    fn a_smaller_area_shows_the_top_left_of_the_screen() {
        let size = Size { cols: 10, rows: 3 };
        let terminal = Terminal::showing(size, "abcdef\r\nsecond\r\nthird");
        let area = Rect::new(0, 0, 3, 2);
        let mut buf = Buffer::empty(area);
        // The cursor, at the end of "third", is outside it.
        assert_eq!(terminal.draw(&mut buf, area), None);
        assert_eq!(buf[(2, 0)].symbol(), "c");
        assert_eq!(buf[(0, 1)].symbol(), "s");
    }

    #[test]
    fn a_tab_is_drawn_and_read_as_blanks() {
        let size = Size { cols: 12, rows: 1 };
        let terminal = Terminal::showing(size, "a\tb");
        let area = Rect::new(0, 0, 12, 1);
        let mut buf = Buffer::empty(area);
        terminal.draw(&mut buf, area);
        assert_eq!(buf[(1, 0)].symbol(), " ");
        assert_eq!(buf[(8, 0)].symbol(), "b");
        assert_eq!(terminal.line_text(0), "a       b");
    }

    fn enc(code: KeyCode, mods: KeyModifiers) -> Vec<u8> {
        encode(KeyEvent::new(code, mods), false)
    }

    #[test]
    fn what_scrolled_off_is_read_before_the_screen() {
        let size = Size { cols: 10, rows: 3 };
        let terminal = Terminal::showing(size, "one\r\ntwo\r\nthree\r\nfour\r\nfive");
        assert_eq!(terminal.line_count(), 5);
        let lines: Vec<String> = (0..6).map(|row| terminal.line_text(row)).collect();
        assert_eq!(lines, ["one", "two", "three", "four", "five", ""]);
        // The cursor is after "five", and the screen starts at "three".
        assert_eq!(terminal.cursor(), (4, 4, 2));
        let area = Rect::new(0, 0, 10, 3);
        let mut buf = Buffer::empty(area);
        terminal.render(&mut buf, area, 0);
        let row = |y| (0..3).map(|x| buf[(x, y)].symbol()).collect::<String>();
        assert_eq!([row(0), row(1), row(2)], ["one", "two", "thr"]);
    }

    #[test]
    fn notifications_are_heard_in_the_output() {
        let heard = |output: &[u8]| {
            let mut osc = Osc::default();
            output
                .iter()
                .filter(|&&byte| osc.feed(byte) == Some(Said::Notice))
                .count()
        };
        assert_eq!(heard(b"\x1b]9;Claude is waiting\x07"), 1);
        assert_eq!(heard(b"x\x1b]777;notify;Done;ok\x1b\\y"), 1);
        assert_eq!(heard(b"\x1b]99;i=1:d=0;Hi\x1b\\"), 1);
        // A title, a progress bar, a folder: no.
        assert_eq!(
            heard(b"\x1b]0;title\x07\x1b]9;4;1;50\x07\x1b]9;9;/tmp\x07"),
            0
        );
        assert_eq!(heard(b"\x1b]9;1 file left\x07"), 1);
    }

    #[test]
    fn a_progress_bar_says_what_the_program_is_doing() {
        let said = |output: &[u8]| {
            let mut osc = Osc::default();
            output.iter().filter_map(|&byte| osc.feed(byte)).last()
        };
        let state = |state| Some(Said::Progress(state));
        assert_eq!(said(b"\x1b]9;4;3\x07"), state(State::Working));
        assert_eq!(said(b"\x1b]9;4;1;42\x1b\\"), state(State::Working));
        assert_eq!(said(b"\x1b]9;4;0;0\x07"), state(State::Done));
        assert_eq!(said(b"\x1b]9;4;4\x07"), state(State::Waiting));
        assert_eq!(said(b"\x1b]9;4;7\x07"), None);
        let terminal = Terminal::showing(Size { cols: 10, rows: 3 }, "");
        terminal.told.lock().progress = Some(State::Working);
        assert_eq!(terminal.progress(), Some(State::Working));
        assert_eq!(terminal.progress(), None);
    }

    #[test]
    fn a_program_reports_its_status_with_osc_7501() {
        let said = |output: &[u8]| {
            let mut osc = Osc::default();
            output.iter().filter_map(|&byte| osc.feed(byte)).last()
        };
        let report = |state, said: Option<&str>| {
            Some(Said::Status(Report {
                state,
                said: said.map(String::from),
            }))
        };
        assert_eq!(
            said(b"\x1b]7501;state=working\x1b\\"),
            report(Some(State::Working), None)
        );
        // "Allow Bash?" in base64, its padding left off.
        assert_eq!(
            said(b"\x1b]7501;state=blocked:kind=permission:msg=QWxsb3cgQmFzaD8\x07"),
            report(Some(State::Waiting), Some("Allow Bash?"))
        );
        assert_eq!(
            said(b"\x1b]7501;state=blocked:kind=question\x07"),
            report(Some(State::Waiting), Some("question asked"))
        );
        assert_eq!(
            said(b"\x1b]7501;app=claude:state=done:msg=RG9uZQ==\x07"),
            report(Some(State::Done), Some("Done"))
        );
        assert_eq!(
            said(b"\x1b]7501;state=error\x07"),
            report(Some(State::Done), Some("failed"))
        );
        assert_eq!(said(b"\x1b]7501;state=idle\x07"), report(None, None));
        assert_eq!(said(b"\x1b]7501;state=clear\x07"), report(None, None));
        // A subagent's, an unknown state, a message with a control
        // character in it ("a\x1bb"), or the question whether it is heard.
        assert_eq!(said(b"\x1b]7501;id=7:state=working\x07"), None);
        assert_eq!(said(b"\x1b]7501;state=sleeping\x07"), None);
        assert_eq!(
            said(b"\x1b]7501;state=done:msg=YRti\x07"),
            report(Some(State::Done), None)
        );
        assert_eq!(said(b"\x1b]7501;?\x1b\\"), Some(Said::Asked));
    }

    #[test]
    fn the_folder_a_shell_says_it_is_in_is_heard() {
        let said = |output: &[u8]| {
            let mut osc = Osc::default();
            output.iter().filter_map(|&byte| osc.feed(byte)).last()
        };
        let folder = |path: &str| Some(Said::Folder(path.into()));
        assert_eq!(
            said(b"\x1b]7;file://host/home/me/my%20dir\x07"),
            folder("/home/me/my dir")
        );
        assert_eq!(said(b"\x1b]7;file:///tmp\x1b\\"), folder("/tmp"));
        assert_eq!(
            said(b"\x1b]7;kitty-shell-cwd://host/a%b\x07"),
            folder("/a%b")
        );
        assert_eq!(said(b"\x1b]7;http://host/x\x07"), None);
    }

    #[test]
    fn keys_are_sent_as_a_terminal_sends_them() {
        assert_eq!(enc(KeyCode::Char('a'), KeyModifiers::NONE), b"a");
        assert_eq!(enc(KeyCode::Char('é'), KeyModifiers::NONE), "é".as_bytes());
        assert_eq!(enc(KeyCode::Char('c'), KeyModifiers::CONTROL), [0x03]);
        assert_eq!(enc(KeyCode::Char('b'), KeyModifiers::ALT), b"\x1bb");
        assert_eq!(enc(KeyCode::Enter, KeyModifiers::NONE), b"\r");
        assert_eq!(enc(KeyCode::Backspace, KeyModifiers::NONE), [0x7f]);
        let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
        assert_eq!(encode(up, false), b"\x1b[A");
        assert_eq!(encode(up, true), b"\x1bOA");
        assert_eq!(enc(KeyCode::Right, KeyModifiers::CONTROL), b"\x1b[1;5C");
        assert_eq!(enc(KeyCode::F(5), KeyModifiers::NONE), b"\x1b[15~");
    }
}

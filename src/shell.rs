//! A program (a session) running in a pseudo-terminal behind a terminal emulator.

use std::{collections::HashMap, io, path::PathBuf, sync::Arc};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::Dimensions,
    index::{Column, Line},
    sync::FairMutex,
    term::{Config, TermMode, cell::Flags},
    tty,
    vte::ansi::{Color as TermColor, NamedColor},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use tokio::sync::mpsc;

/// Where every terminal sends its events, tagged with the terminal's id.
pub type Events = mpsc::UnboundedSender<(usize, Event)>;

#[derive(Clone)]
pub struct Proxy {
    id: usize,
    events: Events,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let _ = self.events.send((self.id, event));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub lines: u16,
}

impl Size {
    pub fn window(self) -> WindowSize {
        WindowSize {
            num_cols: self.cols,
            num_lines: self.lines,
            cell_width: 1,
            cell_height: 1,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines as usize
    }

    fn screen_lines(&self) -> usize {
        self.lines as usize
    }

    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Where the terminal's own cursor is, in buffer rows (scrollback included).
pub struct TermCursor {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

pub struct Shell {
    pub id: usize,
    term: Arc<FairMutex<Term<Proxy>>>,
    /// `None` for a terminal with no process behind it, used in tests.
    sender: Option<EventLoopSender>,
    size: Size,
    /// The process id of the program in the terminal; `None` in tests.
    pub pid: Option<u32>,
}

impl Shell {
    /// Run `command` in a new terminal, or the user's default shell if there
    /// is none. Its events arrive on `events` under `id`.
    pub fn spawn(
        id: usize,
        size: Size,
        command: &[String],
        cwd: Option<PathBuf>,
        events: Events,
    ) -> io::Result<Shell> {
        let proxy = Proxy { id, events };
        // Named, the shell is run as it is: left to the system, macOS would
        // run it under `login`, whose directory is not ours to ask for.
        let shell = std::env::var("SHELL")
            .ok()
            .filter(|shell| !shell.is_empty());
        let command = match command.is_empty() {
            true => shell.as_slice(),
            false => command,
        };
        let options = tty::Options {
            shell: command
                .split_first()
                .map(|(program, args)| tty::Shell::new(program.clone(), args.to_vec())),
            working_directory: cwd,
            env: HashMap::from([
                ("TERM".into(), "xterm-256color".into()),
                ("COLORTERM".into(), "truecolor".into()),
            ]),
            ..tty::Options::default()
        };
        let pty = tty::new(&options, size.window(), 0)?;
        let pid = pty.child().id();
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            proxy.clone(),
        )));
        let event_loop = EventLoop::new(term.clone(), proxy, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();

        Ok(Shell {
            id,
            term,
            sender: Some(sender),
            size,
            pid: Some(pid),
        })
    }

    /// A terminal showing `output`, with no process behind it.
    #[cfg(test)]
    pub fn detached(size: Size, output: &str) -> Shell {
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
        let proxy = Proxy {
            id: 0,
            events: mpsc::unbounded_channel().0,
        };
        let mut term = Term::new(Config::default(), &size, proxy);
        Processor::<StdSyncHandler>::new().advance(&mut term, output.as_bytes());
        Shell {
            id: 0,
            term: Arc::new(FairMutex::new(term)),
            sender: None,
            size,
            pid: None,
        }
    }

    pub fn write(&self, bytes: Vec<u8>) {
        if let Some(sender) = &self.sender
            && !bytes.is_empty()
        {
            let _ = sender.send(Msg::Input(bytes.into()));
        }
    }

    pub fn paste(&self, text: &str) {
        if self.mode().contains(TermMode::BRACKETED_PASTE) {
            self.write(format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes());
        } else {
            self.write(text.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
        }
    }

    pub fn resize(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
        if let Some(sender) = &self.sender {
            let _ = sender.send(Msg::Resize(size.window()));
        }
    }

    /// The program's working directory, as the system reports it.
    pub fn cwd(&self) -> Option<PathBuf> {
        let pid = Pid::from_u32(self.pid?);
        let wanted = ProcessRefreshKind::nothing().with_cwd(UpdateKind::Always);
        let mut system = System::new().ok()?;
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, wanted);
        system.process(pid)?.cwd().map(PathBuf::from)
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// Scrollback plus the visible screen.
    pub fn line_count(&self) -> usize {
        self.term.lock().grid().total_lines()
    }

    pub fn line_text(&self, row: usize) -> String {
        let term = self.term.lock();
        let grid = term.grid();
        let Some(line) = grid_line(grid, row) else {
            return String::new();
        };
        let mut text = String::new();
        for col in 0..grid.columns() {
            let cell = &grid[line][Column(col)];
            if !cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                text.push(cell.c);
                text.extend(cell.zerowidth().into_iter().flatten());
            }
        }
        text.truncate(text.trim_end().len());
        text
    }

    pub fn cursor(&self) -> TermCursor {
        let term = self.term.lock();
        let grid = term.grid();
        let point = grid.cursor.point;
        TermCursor {
            row: (grid.total_lines() - grid.screen_lines()) + point.line.0.max(0) as usize,
            col: point.column.0,
            visible: term.mode().contains(TermMode::SHOW_CURSOR),
        }
    }

    /// Paint buffer rows `top..` into `area`.
    pub fn render(&self, buf: &mut Buffer, area: Rect, top: usize) {
        let term = self.term.lock();
        let grid = term.grid();
        let cols = grid.columns().min(area.width as usize);
        let mut symbol = String::new();
        for y in 0..area.height {
            let Some(line) = grid_line(grid, top + y as usize) else {
                break;
            };
            for col in 0..cols {
                let cell = &grid[line][Column(col)];
                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                symbol.clear();
                symbol.push(cell.c);
                symbol.extend(cell.zerowidth().into_iter().flatten());
                buf[(area.x + col as u16, area.y + y)]
                    .set_symbol(&symbol)
                    .set_style(style(cell.fg, cell.bg, cell.flags));
            }
        }
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(Msg::Shutdown);
        }
    }
}

/// The grid line for a buffer row, where row 0 is the oldest scrollback line.
fn grid_line<G: Dimensions>(grid: &G, row: usize) -> Option<Line> {
    let history = grid.total_lines() - grid.screen_lines();
    (row < grid.total_lines()).then(|| Line(row as i32 - history as i32))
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
            // The host terminal's own default colors.
            _ => Color::Reset,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_cover_scrollback_and_screen() {
        let size = Size { cols: 10, lines: 2 };
        let shell = Shell::detached(size, "one\r\ntwo\r\nthree\r\nfo");
        assert_eq!(shell.line_count(), 4);
        let rows: Vec<String> = (0..5).map(|row| shell.line_text(row)).collect();
        assert_eq!(rows, ["one", "two", "three", "fo", ""]);
        let cursor = shell.cursor();
        assert_eq!((cursor.row, cursor.col, cursor.visible), (3, 2, true));
    }

    #[test]
    fn render_carries_colors_and_attributes() {
        let size = Size { cols: 10, lines: 2 };
        let shell = Shell::detached(size, "\x1b[1;31mred\x1b[0m \x1b[38;2;1;2;3mx");
        let area = Rect::new(0, 0, 10, 2);
        let mut buf = Buffer::empty(area);
        shell.render(&mut buf, area, 0);
        assert_eq!(buf[(0, 0)].fg, Color::Red);
        assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
        assert_eq!(buf[(3, 0)].fg, Color::Reset);
        assert_eq!(buf[(4, 0)].fg, Color::Rgb(1, 2, 3));
    }
    #[test]
    fn with_no_command_the_shell_runs_where_it_was_asked_to() {
        let dir = crate::tree::tests::fixture("shell-bare");
        let size = Size { cols: 10, lines: 2 };
        let events = mpsc::unbounded_channel().0;
        let shell = Shell::spawn(0, size, &[], Some(dir.clone()), events).unwrap();
        // It is there a moment after it is started.
        let found = (0..100).find_map(|_| {
            std::thread::sleep(std::time::Duration::from_millis(20));
            shell.cwd().filter(|cwd| *cwd == dir)
        });
        assert_eq!(found, Some(dir.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

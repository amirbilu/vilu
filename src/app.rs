//! What is open, and which window has the keys.
//!
//! The app takes events and draws frames. It never touches a terminal of its
//! own, so it neither knows nor cares whether the frames go to a client of the
//! server or to the terminal it was started in.
//!
//! For now it holds one session: an agent filling the window. Tabs, the tree
//! and the changes come next.

use std::time::Instant;

use alacritty_terminal::event::Event as TermEvent;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::session::{Events, Size, Terminal};

/// What the server does after an event.
#[derive(Debug, PartialEq)]
pub enum Action {
    Nothing,
    /// Draw every window again.
    Redraw,
    /// Let the window the event came from go.
    Detach,
    /// Stop the server.
    Stop,
}

pub struct App {
    pub started: Instant,
    /// What agents reported, newest last.
    pub reports: Vec<String>,
    /// Why there is no session, when it ended or could not start.
    pub message: Option<String>,
    session: Option<(usize, Terminal)>,
    /// The id the next session's terminal gets, so what an ended one still
    /// says is not taken for the new one's.
    next_id: usize,
    events: Events,
    /// What a session runs: the agent and its arguments.
    agent: (String, Vec<String>),
    /// The session's screen size: that of the window that attached or
    /// resized last.
    size: Size,
    /// `Ctrl-w` was pressed: the next key is for vilu2, not the agent.
    window_key: bool,
}

impl App {
    /// An app whose sessions run `agent`, and whose terminals tell `events`
    /// what they do.
    pub fn new(agent: (String, Vec<String>), events: Events) -> App {
        App {
            started: Instant::now(),
            reports: Vec::new(),
            message: None,
            session: None,
            next_id: 0,
            events,
            agent,
            size: Size { cols: 80, rows: 24 },
            window_key: false,
        }
    }

    pub fn session(&self) -> Option<&Terminal> {
        self.session.as_ref().map(|(_, terminal)| terminal)
    }

    /// A window attached, or resized, to `size`. The session takes its size;
    /// a window attaching with none running starts one.
    pub fn attached(&mut self, size: Size, attaching: bool) {
        self.size = size;
        match &mut self.session {
            Some((_, terminal)) => terminal.resize(size),
            None if attaching => self.start(),
            None => {}
        }
    }

    fn start(&mut self) {
        let id = self.next_id;
        self.next_id += 1;
        let cwd = std::env::current_dir().ok();
        let (program, _) = &self.agent;
        let program = program.clone();
        match Terminal::spawn(id, self.size, self.agent.clone(), cwd, self.events.clone()) {
            Ok(terminal) => {
                self.session = Some((id, terminal));
                self.message = None;
            }
            Err(err) => self.message = Some(format!("could not start {program}: {err}")),
        }
    }

    pub fn on_event(&mut self, event: &Event) -> Action {
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.on_key(*key),
            Event::Paste(text) => {
                if let Some(terminal) = self.session() {
                    terminal.paste(text);
                }
                Action::Nothing
            }
            _ => Action::Nothing,
        }
    }

    fn on_key(&mut self, key: KeyEvent) -> Action {
        let ctrl_w = key.code == KeyCode::Char('w') && key.modifiers == KeyModifiers::CONTROL;
        if std::mem::take(&mut self.window_key) {
            return match key.code {
                KeyCode::Char('d') => Action::Detach,
                // Pressed twice, it is for the agent after all.
                _ if ctrl_w => {
                    if let Some(terminal) = self.session() {
                        terminal.key(key);
                    }
                    Action::Nothing
                }
                _ => Action::Nothing,
            };
        }
        if ctrl_w {
            self.window_key = true;
            return Action::Nothing;
        }
        match self.session() {
            Some(terminal) => terminal.key(key),
            None if key.code == KeyCode::Enter => {
                self.start();
                return Action::Redraw;
            }
            None => {}
        }
        Action::Nothing
    }

    /// What terminal `id` said.
    pub fn on_term_event(&mut self, id: usize, event: TermEvent) -> Action {
        let Some((current, terminal)) = &self.session else {
            return Action::Nothing;
        };
        if *current != id {
            return Action::Nothing;
        }
        match event {
            TermEvent::ChildExit(_) | TermEvent::Exit => {
                self.session = None;
                self.message = Some("the agent exited".into());
                Action::Redraw
            }
            event => match terminal.answer(event) {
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
    pub fn summary(&self, windows: usize) -> String {
        let pid = std::process::id();
        let up = self.started.elapsed().as_secs();
        let agent = match self.session {
            Some(_) => "an agent running",
            None => "no agent running",
        };
        format!("vilu2 server {pid}, up {up}s, {windows} window(s) attached, {agent}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    fn app() -> App {
        App::new(("cat".into(), Vec::new()), mpsc::unbounded_channel().0)
    }

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn ctrl_w_then_d_detaches_and_nothing_else_does() {
        let mut app = app();
        let ctrl_w = key(KeyCode::Char('w'), KeyModifiers::CONTROL);
        let d = key(KeyCode::Char('d'), KeyModifiers::NONE);
        assert_eq!(app.on_event(&d), Action::Nothing);
        assert_eq!(app.on_event(&ctrl_w), Action::Nothing);
        assert_eq!(app.on_event(&d), Action::Detach);
        // Any other key after Ctrl-w ends the wait.
        app.on_event(&ctrl_w);
        app.on_event(&key(KeyCode::Char('x'), KeyModifiers::NONE));
        assert_eq!(app.on_event(&d), Action::Nothing);
    }

    #[test]
    fn what_an_ended_terminal_says_is_not_taken_for_the_current_one() {
        let mut app = app();
        assert_eq!(app.on_term_event(3, TermEvent::Exit), Action::Nothing);
        assert_eq!(app.message, None);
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

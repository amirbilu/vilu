//! What is open, and which window has the keys.
//!
//! The app takes events and draws frames. It never touches a terminal of its
//! own, so it neither knows nor cares whether the frames go to a client of the
//! server or to the terminal it was started in.
//!
//! For now it holds only what the placeholder screen shows: enough to see the
//! server and its windows working, until the tabs, tree and changes arrive.

use std::time::Instant;

use crossterm::event::{Event, KeyCode, KeyEventKind};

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
    /// The last key pressed in any window.
    pub last_key: Option<String>,
    /// What agents reported, newest last.
    pub reports: Vec<String>,
}

impl App {
    pub fn new() -> App {
        App {
            started: Instant::now(),
            last_key: None,
            reports: Vec::new(),
        }
    }

    pub fn on_event(&mut self, event: &Event) -> Action {
        let Event::Key(key) = event else {
            return Action::Nothing;
        };
        if key.kind == KeyEventKind::Release {
            return Action::Nothing;
        }
        match key.code {
            KeyCode::Char('q') => Action::Detach,
            KeyCode::Char('Q') => Action::Stop,
            _ => {
                self.last_key = Some(key.code.to_string());
                Action::Redraw
            }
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
        format!("vilu2 server {pid}, up {up}s, {windows} window(s) attached")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEvent, KeyModifiers};

    fn key(c: char) -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
    }

    #[test]
    fn q_leaves_the_window_and_shift_q_stops_the_server() {
        let mut app = App::new();
        assert_eq!(app.on_event(&key('j')), Action::Redraw);
        assert_eq!(app.last_key.as_deref(), Some("j"));
        assert_eq!(app.on_event(&key('q')), Action::Detach);
        assert_eq!(app.on_event(&key('Q')), Action::Stop);
    }

    #[test]
    fn only_the_last_reports_are_kept() {
        let mut app = App::new();
        for n in 0..8 {
            app.report(vec![format!("{n}")]);
        }
        assert_eq!(app.reports, ["3", "4", "5", "6", "7"]);
    }
}

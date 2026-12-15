//! The background process: it runs the app, takes events from each
//! attached window, and draws a frame for each at its own size.

use std::{collections::HashMap, fs, io, path::Path, time::Duration};

use crossterm::{
    event::Event,
    terminal::{Clear, ClearType},
};
use futures_util::future::join_all;
use ratatui::{Terminal, TerminalOptions, Viewport, backend::CrosstermBackend, layout::Rect};
use tokio::{
    io::AsyncWriteExt,
    net::{UnixListener, UnixStream},
    sync::mpsc,
    task::JoinHandle,
    time::{MissedTickBehavior, interval, timeout},
};

use super::{ToClient, ToServer};
use crate::{
    Result, agent,
    app::{Action, App},
    session::Size,
    ui,
};

/// Run the app in the background until told to stop. Started by a client,
/// as `vilu2 __serve`.
pub fn run() -> Result {
    // A session of its own, so closing the terminal it was started from
    // doesn't reach it. It fails only for a process that already leads one,
    // which is as good.
    let _ = rustix::process::setsid();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve())
}

/// One socket: a window once it has attached, or a one-off such as `ls`.
struct Connection {
    /// Encoded messages for its writer. A frame is queued only when this is
    /// empty, so a window still writing one is skipped, not queued for, and
    /// there is always room for the message after it.
    out: mpsc::Sender<Vec<u8>>,
    writer: JoinHandle<()>,
    window: Option<Window>,
}

/// An attached window.
struct Window {
    terminal: Terminal<CrosstermBackend<Vec<u8>>>,
    /// Something changed since its last frame.
    stale: bool,
}

async fn serve() -> Result {
    let path = super::socket();
    let listener = listen(&path)?;
    // What each connection says; `None` once it has closed.
    let (heard, mut hearing) = mpsc::unbounded_channel::<(usize, Option<ToServer>)>();
    let mut connections: HashMap<usize, Connection> = HashMap::new();
    let mut next_id = 0;
    // What the agents' terminals say: their screen changed, or they ended.
    let (said, mut saying) = mpsc::unbounded_channel();
    let mut app = App::new(agent::command(), said);
    // At most this often a frame is drawn, however fast things change.
    let mut tick = interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        let stale = connections
            .values()
            .any(|c| c.window.as_ref().is_some_and(|w| w.stale));
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    connections.insert(next_id, connect(next_id, stream, heard.clone()));
                    next_id += 1;
                }
                // One connection that could not be taken, as when the
                // process is out of file handles for a moment, is no
                // reason to stop. A pause keeps a lasting failure from
                // spinning.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some((id, said)) = hearing.recv() => {
                let action = match said {
                    Some(said) => hear(&mut app, &mut connections, id, said),
                    None => {
                        connections.remove(&id);
                        Action::Redraw
                    }
                };
                match action {
                    Action::Nothing => {}
                    Action::Redraw => mark_stale(&mut connections),
                    Action::Detach => {
                        if let Some(connection) = connections.remove(&id) {
                            // There is always room for this; see `out`.
                            tell(&connection.out, &ToClient::Bye("detached".into()));
                        }
                        mark_stale(&mut connections);
                    }
                    Action::Stop => break,
                }
            }
            Some((terminal, event)) = saying.recv() => {
                if app.on_term_event(terminal, event) == Action::Redraw {
                    mark_stale(&mut connections);
                }
            }
            _ = tick.tick(), if stale => draw(&app, &mut connections),
        }
    }

    // Stopping: every window is told, and all are given one moment together
    // to hear it.
    drop(listener);
    let _ = fs::remove_file(&path);
    let writers: Vec<_> = connections
        .into_values()
        .map(|connection| {
            tell(&connection.out, &ToClient::Bye("the server stopped".into()));
            connection.writer
        })
        .collect();
    let _ = timeout(Duration::from_secs(1), join_all(writers)).await;
    Ok(())
}

fn mark_stale(connections: &mut HashMap<usize, Connection>) {
    for window in connections.values_mut().filter_map(|c| c.window.as_mut()) {
        window.stale = true;
    }
}

/// Listen on `path`, unless a server already does.
fn listen(path: &Path) -> Result<UnixListener> {
    super::make_folder(path)?;
    if std::os::unix::net::UnixStream::connect(path).is_ok() {
        return Err("a server is already running".into());
    }
    // What is left of a server that is gone.
    let _ = fs::remove_file(path);
    Ok(UnixListener::bind(path)?)
}

/// Start reading from and writing to a new connection.
fn connect(
    id: usize,
    stream: UnixStream,
    heard: mpsc::UnboundedSender<(usize, Option<ToServer>)>,
) -> Connection {
    let (mut reader, mut writer) = stream.into_split();
    // Reads apart from the loop, where a read cut short would lose bytes.
    tokio::spawn(async move {
        while let Ok(Some(said)) = super::receive(&mut reader).await {
            if heard.send((id, Some(said))).is_err() {
                return;
            }
        }
        let _ = heard.send((id, None));
    });
    // Writes apart from the loop, so a slow window holds up no other.
    let (out, mut outgoing) = mpsc::channel::<Vec<u8>>(2);
    let writer = tokio::spawn(async move {
        while let Some(bytes) = outgoing.recv().await {
            if writer.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    Connection {
        out,
        writer,
        window: None,
    }
}

/// Act on what connection `id` said.
fn hear(
    app: &mut App,
    connections: &mut HashMap<usize, Connection>,
    id: usize,
    said: ToServer,
) -> Action {
    match said {
        ToServer::Attach { cols, rows } => {
            let Some(connection) = connections.get_mut(&id) else {
                return Action::Nothing;
            };
            match Window::new(cols, rows) {
                Ok(window) => connection.window = Some(window),
                Err(_) => return Action::Detach,
            }
            app.attached(Size { cols, rows }, true);
            Action::Redraw
        }
        // Only a window that has attached has a size to change.
        ToServer::Event(Event::Resize(cols, rows)) => {
            let Some(window) = connections.get_mut(&id).and_then(|c| c.window.as_mut()) else {
                return Action::Nothing;
            };
            match Window::new(cols, rows) {
                Ok(resized) => *window = resized,
                Err(_) => return Action::Detach,
            }
            app.attached(Size { cols, rows }, false);
            Action::Redraw
        }
        ToServer::Event(event) => app.on_event(&event),
        ToServer::List => {
            let windows = connections.values().filter(|c| c.window.is_some()).count();
            if let Some(connection) = connections.get(&id) {
                tell(&connection.out, &ToClient::Text(app.summary(windows)));
            }
            Action::Nothing
        }
        ToServer::Kill => Action::Stop,
        ToServer::Report(args) => {
            app.report(args);
            Action::Redraw
        }
    }
}

impl Window {
    /// A window of this size, whose first frame clears the screen and draws
    /// everything. Not cleared with `terminal.clear()`, nor resized with
    /// `terminal.resize()`: both ask a real terminal where its cursor is.
    fn new(cols: u16, rows: u16) -> io::Result<Window> {
        let mut bytes = Vec::new();
        crossterm::queue!(bytes, Clear(ClearType::All))?;
        let viewport = Viewport::Fixed(Rect::new(0, 0, cols, rows));
        let terminal =
            Terminal::with_options(CrosstermBackend::new(bytes), TerminalOptions { viewport })?;
        Ok(Window {
            terminal,
            stale: true,
        })
    }
}

/// Queue a message for a connection, on its `out`. Whether it was queued: not when the
/// connection's queue is full or it has closed.
fn tell(out: &mpsc::Sender<Vec<u8>>, message: &ToClient) -> bool {
    super::encode(message).is_ok_and(|bytes| out.try_send(bytes).is_ok())
}

/// Draw a frame for every window that needs one and has taken the last.
fn draw(app: &App, connections: &mut HashMap<usize, Connection>) {
    let windows = connections.values().filter(|c| c.window.is_some()).count();
    for connection in connections.values_mut() {
        // A window still writing its last frame gets the newest state once
        // it has caught up, not every frame in between.
        let caught_up = connection.out.capacity() == connection.out.max_capacity();
        let Some(window) = connection.window.as_mut() else {
            continue;
        };
        if !window.stale || !caught_up {
            continue;
        }
        if window
            .terminal
            .draw(|frame| ui::draw(frame, app, windows))
            .is_err()
        {
            continue;
        }
        let bytes = std::mem::take(window.terminal.backend_mut().writer_mut());
        // A frame not queued is drawn again: what it changed is still to
        // reach the window.
        window.stale = !bytes.is_empty() && !tell(&connection.out, &ToClient::Frame(bytes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_starts_from_a_clear_screen() {
        let mut window = Window::new(70, 16).unwrap();
        assert_eq!(
            window.terminal.backend_mut().writer_mut().as_slice(),
            b"\x1b[2J"
        );
    }

    #[tokio::test]
    async fn only_an_attached_window_can_be_resized() {
        let (heard, _hearing) = mpsc::unbounded_channel();
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let mut connections = HashMap::from([(0, connect(0, ours, heard))]);
        let mut app = App::new(("cat".into(), Vec::new()), mpsc::unbounded_channel().0);
        let resize = ToServer::Event(Event::Resize(90, 20));
        assert_eq!(hear(&mut app, &mut connections, 0, resize), Action::Nothing);
        assert!(connections[&0].window.is_none());

        let attach = ToServer::Attach { cols: 70, rows: 16 };
        assert_eq!(hear(&mut app, &mut connections, 0, attach), Action::Redraw);
        let resize = ToServer::Event(Event::Resize(90, 20));
        assert_eq!(hear(&mut app, &mut connections, 0, resize), Action::Redraw);
        let window = connections.get_mut(&0).unwrap().window.as_mut().unwrap();
        assert_eq!(window.terminal.get_frame().area().width, 90);
    }
}

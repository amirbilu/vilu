//! The background process: it runs the app, takes events from each
//! attached client, and draws a frame for each at its own size.

use std::{collections::HashMap, fs, io, path::Path, time::Duration};

use crossterm::{
    cursor::SetCursorStyle,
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
    config,
    session::Size,
    state, ui,
};

/// Run the app in the background until told to stop. Started by a client,
/// as `vilu __serve`.
pub fn run() -> Result {
    // A session of its own, so closing the terminal it was started from
    // doesn't reach it. It fails only for a process that already leads one,
    // which is as good.
    let _ = rustix::process::setsid();
    // A skill installed by an older vilu says what this one does.
    crate::skill::refresh();
    // Claude Code's hooks, for the tabs to hand it. Without them, tabs
    // still work; they only can't tell what it is doing.
    if let Some(dir) = crate::hooks::plugin_dir()
        && let Err(err) = crate::hooks::write_plugin(&dir)
    {
        eprintln!("vilu: {}: {err}", dir.display());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(serve())
}

/// One socket: a terminal showing vilu once it has attached, or a one-off
/// such as `ls`.
struct Client {
    /// Encoded messages for its writer. A frame is queued only when this is
    /// empty, so a client still writing one is skipped, not queued for, and
    /// there is always room for the message after it.
    out: mpsc::Sender<Vec<u8>>,
    writer: JoinHandle<()>,
    display: Option<Display>,
}

/// What an attached client's screen is drawn on.
struct Display {
    terminal: Terminal<CrosstermBackend<Vec<u8>>>,
    /// Something changed since its last frame.
    stale: bool,
    /// A program rang the bell, which goes to the client's own terminal
    /// with the next frame, as tmux passes it on: that terminal can say so
    /// while you are in another window.
    bell: bool,
    /// The cursor shape last sent: a block when keys are vilu's, as in
    /// vim; the terminal's own while typing to the program.
    block: Option<bool>,
}

async fn serve() -> Result {
    let path = super::socket();
    let listener = listen(&path)?;
    // What each client says; `None` once it has closed.
    let (heard, mut hearing) = mpsc::unbounded_channel::<(usize, Option<ToServer>)>();
    let mut clients: HashMap<usize, Client> = HashMap::new();
    let mut next_id = 0;
    // What the agents' terminals say: their screen changed, or they ended.
    let (said, mut saying) = mpsc::unbounded_channel();
    // What is done off to the side: git asked, files changing.
    let (news, mut hearing_news) = mpsc::unbounded_channel();
    let mut app = App::new(agent::command(), said, news);
    // The tabs open when the last server stopped, and what is saved now.
    let state = state::file();
    let mut saved = state.as_deref().and_then(state::load).unwrap_or_default();
    // The config is read now, and again whenever it is written; first, as
    // it says what resumes an agent.
    let mut config_written = config::modified();
    app.set_config(config::load());
    app.reopen(&saved);
    // Git and files being read are looked after this often.
    let mut slow = interval(Duration::from_millis(500));
    slow.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // At most this often a frame is drawn, however fast things change.
    let mut tick = interval(Duration::from_millis(16));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);

    loop {
        let stale = clients
            .values()
            .any(|c| c.display.as_ref().is_some_and(|d| d.stale));
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    clients.insert(next_id, connect(next_id, stream, heard.clone()));
                    next_id += 1;
                }
                // One client that could not be taken, as when the
                // process is out of file handles for a moment, is no
                // reason to stop. A pause keeps a lasting failure from
                // spinning.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some((id, said)) = hearing.recv() => {
                let action = match said {
                    Some(said) => hear(&mut app, &mut clients, id, said),
                    None => {
                        clients.remove(&id);
                        app.detach(id);
                        Action::Redraw
                    }
                };
                match action {
                    Action::Nothing => {}
                    Action::Redraw => mark_stale(&mut clients),
                    Action::Detach => {
                        app.detach(id);
                        if let Some(client) = clients.remove(&id) {
                            // There is always room for this; see `out`.
                            tell(&client.out, &ToClient::Bye("detached".into()));
                        }
                        mark_stale(&mut clients);
                    }
                    Action::Refresh => {
                        if let Some(display) = clients.get_mut(&id).and_then(|c| c.display.as_mut()) {
                            let area = display.terminal.get_frame().area();
                            if let Ok(fresh) = Display::new(area.width, area.height) {
                                *display = fresh;
                            }
                        }
                    }
                    Action::Stop => break,
                }
                ring(&mut app, &mut clients, false);
            }
            Some((terminal, event)) = saying.recv() => {
                let rang = matches!(event, alacritty_terminal::event::Event::Bell);
                if app.on_term_event(terminal, event) == Action::Redraw {
                    mark_stale(&mut clients);
                }
                ring(&mut app, &mut clients, rang);
            }
            Some(news) = hearing_news.recv() => {
                if app.on_news(news) {
                    mark_stale(&mut clients);
                }
            }
            _ = slow.tick() => {
                let now = app.saved();
                if let Some(file) = state.as_deref().filter(|_| now != saved) {
                    state::save(file, &now);
                    saved = now;
                }
                let written = config::modified();
                if written != config_written {
                    config_written = written;
                    app.set_config(config::load());
                    mark_stale(&mut clients);
                }
                if app.tick() {
                    mark_stale(&mut clients);
                }
            }
            _ = tick.tick(), if stale => draw(&app, &mut clients),
        }
    }

    // Stopping: every client is told, and all are given one moment together
    // to hear it.
    drop(listener);
    // As it is now: a tab closed just before is not opened again.
    if let Some(file) = state.as_deref() {
        state::save(file, &app.saved());
    }
    let _ = fs::remove_file(&path);
    let writers: Vec<_> = clients
        .into_values()
        .map(|client| {
            tell(&client.out, &ToClient::Bye("the server stopped".into()));
            client.writer
        })
        .collect();
    let _ = timeout(Duration::from_secs(1), join_all(writers)).await;
    Ok(())
}

/// Ring every client's terminal with its next frame, if a program rang or
/// a tab began to call for you out of sight.
fn ring(app: &mut App, clients: &mut HashMap<usize, Client>, rang: bool) {
    if app.take_bell() || rang {
        for display in clients.values_mut().filter_map(|c| c.display.as_mut()) {
            display.bell = true;
            display.stale = true;
        }
    }
}

fn mark_stale(clients: &mut HashMap<usize, Client>) {
    for display in clients.values_mut().filter_map(|c| c.display.as_mut()) {
        display.stale = true;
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

/// Start reading from and writing to a new client.
fn connect(
    id: usize,
    stream: UnixStream,
    heard: mpsc::UnboundedSender<(usize, Option<ToServer>)>,
) -> Client {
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
    // Writes apart from the loop, so a slow client holds up no other.
    let (out, mut outgoing) = mpsc::channel::<Vec<u8>>(2);
    let writer = tokio::spawn(async move {
        while let Some(bytes) = outgoing.recv().await {
            if writer.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    Client {
        out,
        writer,
        display: None,
    }
}

/// Act on what client `id` said.
fn hear(app: &mut App, clients: &mut HashMap<usize, Client>, id: usize, said: ToServer) -> Action {
    match said {
        ToServer::Attach { cols, rows } => {
            let Some(client) = clients.get_mut(&id) else {
                return Action::Nothing;
            };
            match Display::new(cols, rows) {
                Ok(display) => client.display = Some(display),
                Err(_) => return Action::Detach,
            }
            app.attach(id, Size { cols, rows });
            Action::Redraw
        }
        // Only a client that has attached has a size to change.
        ToServer::Event(Event::Resize(cols, rows)) => {
            let Some(display) = clients.get_mut(&id).and_then(|c| c.display.as_mut()) else {
                return Action::Nothing;
            };
            match Display::new(cols, rows) {
                Ok(resized) => *display = resized,
                Err(_) => return Action::Detach,
            }
            app.resize(id, Size { cols, rows });
            Action::Redraw
        }
        ToServer::Event(event) => app.on_event(id, &event),
        ToServer::List => {
            if let Some(client) = clients.get(&id) {
                tell(&client.out, &ToClient::Text(app.summary()));
            }
            Action::Nothing
        }
        ToServer::Kill => Action::Stop,
        ToServer::SetState { tab, state, said } => app.set_state(tab, state, said),
        ToServer::Session { tab, session } => app.set_session(tab, session),
        ToServer::Doing { tab, cwd, editing } => app.set_doing(tab, cwd, editing),
        ToServer::TabSend { tab, text } => {
            let answer = app.send_to(&tab, &text);
            if let Some(client) = clients.get(&id) {
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Redraw
        }
        ToServer::TabNew { agent, dir } => {
            let answer = app.tab_new(&agent, &dir);
            if let Some(client) = clients.get(&id) {
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Redraw
        }
        ToServer::TabClose { tab, force } => {
            let answer = app.tab_close(&tab, force);
            if let Some(client) = clients.get(&id) {
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Redraw
        }
        ToServer::TabCapture { tab, history } => {
            if let Some(client) = clients.get(&id) {
                let answer = app.tab_capture(&tab, history);
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Nothing
        }
        ToServer::TabState { tab } => {
            if let Some(client) = clients.get(&id) {
                let answer = app.tab_state(&tab);
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Nothing
        }
    }
}

impl Display {
    /// A display of this size, whose first frame clears the screen and draws
    /// everything. Not cleared with `terminal.clear()`, nor resized with
    /// `terminal.resize()`: both ask a real terminal where its cursor is.
    fn new(cols: u16, rows: u16) -> io::Result<Display> {
        let mut bytes = Vec::new();
        crossterm::queue!(bytes, Clear(ClearType::All))?;
        let viewport = Viewport::Fixed(Rect::new(0, 0, cols, rows));
        let terminal =
            Terminal::with_options(CrosstermBackend::new(bytes), TerminalOptions { viewport })?;
        Ok(Display {
            terminal,
            stale: true,
            bell: false,
            block: None,
        })
    }
}

/// Queue a message for a client, on its `out`. Whether it was queued: not
/// when the client's queue is full or it has closed.
fn tell(out: &mpsc::Sender<Vec<u8>>, message: &ToClient) -> bool {
    super::encode(message).is_ok_and(|bytes| out.try_send(bytes).is_ok())
}

/// Draw a frame for every client that needs one and has taken the last.
fn draw(app: &App, clients: &mut HashMap<usize, Client>) {
    for (&id, client) in clients.iter_mut() {
        // A client still writing its last frame gets the newest state once
        // it has caught up, not every frame in between.
        let caught_up = client.out.capacity() == client.out.max_capacity();
        let Some(display) = client.display.as_mut() else {
            continue;
        };
        if !display.stale || !caught_up {
            continue;
        }
        if display
            .terminal
            .draw(|frame| ui::draw(frame, app, id))
            .is_err()
        {
            continue;
        }
        let mut bytes = std::mem::take(display.terminal.backend_mut().writer_mut());
        if std::mem::take(&mut display.bell) {
            bytes.push(0x07);
        }
        let block = app.view(id).is_some_and(|view| !view.typing());
        if display.block != Some(block) {
            let shape = if block {
                SetCursorStyle::SteadyBlock
            } else {
                SetCursorStyle::DefaultUserShape
            };
            // Writing to a Vec cannot fail.
            let _ = crossterm::queue!(bytes, shape);
        }
        // A frame not queued is drawn again: what it changed is still to
        // reach the client.
        let sent = bytes.is_empty() || tell(&client.out, &ToClient::Frame(bytes));
        display.stale = !sent;
        if sent {
            display.block = Some(block);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_display_starts_from_a_clear_screen() {
        let mut display = Display::new(70, 16).unwrap();
        assert_eq!(
            display.terminal.backend_mut().writer_mut().as_slice(),
            b"\x1b[2J"
        );
    }

    #[tokio::test]
    async fn only_an_attached_client_can_be_resized() {
        let (heard, _hearing) = mpsc::unbounded_channel();
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let mut clients = HashMap::from([(0, connect(0, ours, heard))]);
        let mut app = App::new(
            ("cat".into(), Vec::new()),
            mpsc::unbounded_channel().0,
            mpsc::unbounded_channel().0,
        );
        let resize = ToServer::Event(Event::Resize(90, 20));
        assert_eq!(hear(&mut app, &mut clients, 0, resize), Action::Nothing);
        assert!(clients[&0].display.is_none());

        let attach = ToServer::Attach { cols: 70, rows: 16 };
        assert_eq!(hear(&mut app, &mut clients, 0, attach), Action::Redraw);
        let resize = ToServer::Event(Event::Resize(90, 20));
        assert_eq!(hear(&mut app, &mut clients, 0, resize), Action::Redraw);
        let display = clients.get_mut(&0).unwrap().display.as_mut().unwrap();
        assert_eq!(display.terminal.get_frame().area().width, 90);
    }
}

//! The background process: it runs the app, takes events from each
//! attached client, and draws a frame for each at its own size.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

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
    signal::unix::{SignalKind, signal},
    sync::mpsc,
    task::JoinHandle,
    time::{MissedTickBehavior, interval, timeout},
};

use super::{ToClient, ToServer};
use crate::{
    Result, agent,
    app::{Action, App},
    config, crash,
    session::Size,
    state, ui,
};

/// Run the app in the background until told to stop. Started by a client,
/// as `vilu __serve`, or by the server it replaces, as `vilu __serve
/// --after`, to begin once that one has gone.
pub fn run(args: &[String]) -> Result {
    // A session of its own, so closing the terminal it was started from
    // doesn't reach it. It fails only for a process that already leads one,
    // which is as good.
    let _ = rustix::process::setsid();
    crash::install();
    if args.first().is_some_and(|arg| arg == AFTER) {
        after();
    }
    // A skill installed by an older vilu says what this one does.
    crate::skill::refresh();
    // What vilu 0.7.4 handed Claude Code in its tabs, unused since.
    if let Some(folder) = state::folder() {
        let _ = fs::remove_dir_all(folder.join("claude-plugin"));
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
    // Held till this process ends, however it ends.
    let _only = match state::folder() {
        Some(folder) => only(&folder).await?,
        None => None,
    };
    let path = super::socket();
    let mut listener = listen(&path)?;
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
    // The binary to start in this one's place, on `vilu restart`.
    let mut next: Option<PathBuf> = None;
    // Told to stop by the system, as when it shuts down or the user logs
    // out: the clients hear of it, as on `vilu kill`.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut hangup = signal(SignalKind::hangup())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut signalled = false;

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
                    // A command such as `vilu ls` waits for its answer:
                    // it is told what went wrong instead.
                    Some(said) => crash::guard(|| hear(&mut app, &mut clients, id, said))
                        .unwrap_or_else(|| {
                            if let Some(client) = clients.get(&id) {
                                tell(&client.out, &ToClient::Error(crash::told()));
                            }
                            bug(&mut app)
                        }),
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
                    Action::Restart(exe) => {
                        next = Some(exe);
                        break;
                    }
                }
                ring(&mut app, &mut clients, false);
            }
            Some((terminal, event)) = saying.recv() => {
                let rang = matches!(event, alacritty_terminal::event::Event::Bell);
                let action = crash::guard(|| app.on_term_event(terminal, event))
                    .unwrap_or_else(|| bug(&mut app));
                if action == Action::Redraw {
                    mark_stale(&mut clients);
                }
                ring(&mut app, &mut clients, rang);
            }
            Some(news) = hearing_news.recv() => {
                if crash::guard(|| app.on_news(news)).unwrap_or_else(|| bug(&mut app) == Action::Redraw) {
                    mark_stale(&mut clients);
                }
            }
            _ = slow.tick() => {
                // A socket taken away, as by what tidies the temporary
                // folder, is put back: without it nobody reaches the
                // agents, which go on running here.
                if fs::symlink_metadata(&path).is_err()
                    && let Ok(again) = listen(&path)
                {
                    listener = again;
                }
                let slow = crash::guard(|| {
                    let now = app.saved();
                    if let Some(file) = state.as_deref().filter(|_| now != saved) {
                        state::save(file, &now);
                        saved = now;
                    }
                    let written = config::modified();
                    let read = written != config_written;
                    if read {
                        config_written = written;
                        app.set_config(config::load());
                    }
                    app.tick() || read
                });
                if slow.unwrap_or_else(|| bug(&mut app) == Action::Redraw) {
                    mark_stale(&mut clients);
                }
            }
            _ = tick.tick(), if stale => draw(&mut app, &mut clients),
            _ = terminate.recv() => signalled = true,
            _ = hangup.recv() => signalled = true,
            _ = interrupt.recv() => signalled = true,
        }
        if signalled {
            break;
        }
    }

    // Stopping: every client is told, and all are given one moment together
    // to hear it.
    drop(listener);
    // As it is now: a tab closed just before is not opened again. Not
    // when the system stops everything at once: the agents are told to end
    // as this is, and a tab that closed for that is one to open again.
    if let Some(file) = state.as_deref().filter(|_| !signalled) {
        state::save(file, &app.saved());
    }
    let _ = fs::remove_file(&path);
    // Started now, it takes over once this process has gone, and with it
    // the agents: they can't be resumed while they still run here.
    let bye = match &next {
        Some(exe) => match start(exe, &path) {
            Ok(()) => super::RESTARTING.to_string(),
            Err(err) => format!("the server stopped, and could not start again: {err}"),
        },
        None => "the server stopped".to_string(),
    };
    let writers: Vec<_> = clients
        .into_values()
        .map(|client| {
            tell(&client.out, &ToClient::Bye(bye.clone()));
            client.writer
        })
        .collect();
    let _ = timeout(Duration::from_secs(1), join_all(writers)).await;
    Ok(())
}

/// What a server started by the one it replaces is told: wait for it.
const AFTER: &str = "--after";

/// Start `exe` as the server to follow this one, with what it says going
/// where a client starts one's would. Its input is a pipe whose other end
/// this process holds till it ends, closed then by the system however it
/// ends: the new server waits to read the end of it.
fn start(exe: &Path, socket: &Path) -> io::Result<()> {
    let (reader, writer) = io::pipe()?;
    Command::new(exe)
        .arg(crate::SERVE)
        .arg(AFTER)
        .stdin(reader)
        .stdout(Stdio::null())
        .stderr(fs::File::create(socket.with_file_name("server.log"))?)
        .spawn()?;
    // Held till this process ends; the pipe's ends are not passed on to
    // what it starts.
    std::mem::forget(writer);
    Ok(())
}

/// Until the server before has gone, which ends its pipe on our input, or
/// ten seconds.
fn after() {
    let (gone, going) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut io::sink());
        let _ = gone.send(());
    });
    let _ = going.recv_timeout(Duration::from_secs(10));
}

/// What follows a panic caught in the loop: everyone is told, and the
/// screen is drawn again, as what was drawn may be half done.
fn bug(app: &mut App) -> Action {
    app.tell_all(&crash::told());
    Action::Redraw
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

/// The one server there is for what vilu keeps: a lock on a file beside
/// the saved tabs, `None` where none can be kept. A second server, started
/// at the same moment or after the first's socket was lost, would open the
/// same tabs and resume the same conversations again.
///
/// A server just stopping is waited for a moment: it lets go as it ends.
async fn only(folder: &Path) -> Result<Option<fs::File>> {
    use rustix::fs::{FlockOperation, flock};
    let _ = fs::create_dir_all(folder);
    let Ok(file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("lock"))
    else {
        return Ok(None);
    };
    for _ in 0..50 {
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(Some(file)),
            Err(rustix::io::Errno::WOULDBLOCK) => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // A folder kept where files cannot be locked.
            Err(_) => return Ok(None),
        }
    }
    Err("a server is already running".into())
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
        ToServer::Version => {
            if let Some(client) = clients.get(&id) {
                tell(&client.out, &ToClient::Text(super::VERSION.into()));
            }
            Action::Nothing
        }
        ToServer::Restart { now, exe } => {
            let working = app.working();
            let Some(client) = clients.get(&id) else {
                return Action::Nothing;
            };
            if !now && !working.is_empty() {
                tell(&client.out, &ToClient::Error(working.join(", ")));
                return Action::Nothing;
            }
            tell(&client.out, &ToClient::Text(super::RESTARTING.into()));
            Action::Restart(exe)
        }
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
        ToServer::Tabs => {
            if let Some(client) = clients.get(&id) {
                tell(&client.out, &ToClient::Text(app.tabs_json()));
            }
            Action::Nothing
        }
        ToServer::TabOpen {
            agent,
            dir,
            prompt,
            parent,
        } => {
            let answer = app.tab_open(&agent, &dir, prompt, parent);
            if let Some(client) = clients.get(&id) {
                tell(
                    &client.out,
                    &answer.map_or_else(ToClient::Error, ToClient::Text),
                );
            }
            Action::Redraw
        }
        ToServer::TabSwitch { tab } => {
            let answer = app.tab_switch(&tab);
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
/// One whose frame hit a bug is drawn whole next time, from a clear screen.
fn draw(app: &mut App, clients: &mut HashMap<usize, Client>) {
    let mut failed = false;
    for (&id, client) in clients.iter_mut() {
        if crash::guard(|| draw_one(app, id, client)).is_none() {
            failed = true;
            if let Some(display) = client.display.as_mut() {
                let area = display.terminal.get_frame().area();
                match Display::new(area.width, area.height) {
                    Ok(fresh) => {
                        *display = Display {
                            stale: false,
                            ..fresh
                        }
                    }
                    Err(_) => display.stale = false,
                }
            }
        }
    }
    // Said with the next frame: drawn again now, the same bug would only
    // be hit again.
    if failed {
        bug(app);
    }
}

fn draw_one(app: &App, id: usize, client: &mut Client) {
    // A client still writing its last frame gets the newest state once
    // it has caught up, not every frame in between.
    let caught_up = client.out.capacity() == client.out.max_capacity();
    let Some(display) = client.display.as_mut() else {
        return;
    };
    if !display.stale || !caught_up {
        return;
    }
    if display
        .terminal
        .draw(|frame| ui::draw(frame, app, id))
        .is_err()
    {
        return;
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

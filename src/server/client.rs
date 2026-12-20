//! A client of the server: it sets up the terminal, sends keys and size,
//! and writes back the frames it receives.

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use crossterm::{
    event::{
        DisableBracketedPaste, DisableFocusChange, EnableBracketedPaste, EnableFocusChange,
        EventStream,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures_util::StreamExt;
use tokio::{io::AsyncWriteExt, net::UnixStream, sync::mpsc};

use super::{ToClient, ToServer};
use crate::Result;
use crate::app::State;

/// Connect to the server, starting it first if nothing answers, and stay
/// attached until it detaches or the server stops. A server restarting is
/// waited for, and attached to again.
pub fn attach() -> Result {
    runtime()?.block_on(async {
        let mut stream = connect_or_start().await?;
        // As tmux does, a server of another version is used as it is, and
        // not replaced: its agents are working.
        if let Some(theirs) = version().await.filter(|theirs| theirs != super::VERSION) {
            eprintln!(
                "vilu: the server running is vilu {theirs}, and this is {}: \
                 vilu restart starts this one, and resumes the agents",
                super::VERSION
            );
            tokio::time::sleep(Duration::from_millis(1500)).await;
        }
        loop {
            let reason = attached(stream).await?;
            if reason != super::RESTARTING {
                if !reason.is_empty() {
                    println!("[{reason}]");
                }
                return Ok(());
            }
            stream = reconnect().await?;
        }
    })
}

/// The server's version, when another client asks: `None` for one older
/// than the question, which ends the connection rather than answer.
async fn version() -> Option<String> {
    let mut stream = connect().await.ok()?;
    super::send(&mut stream, &ToServer::Version).await.ok()?;
    match super::receive(&mut stream).await {
        Ok(Some(ToClient::Text(version))) => Some(version),
        _ => Some("older than 0.7.4".into()),
    }
}

/// The server that follows one restarting, once it listens.
async fn reconnect() -> Result<UnixStream> {
    for _ in 0..500 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(stream) = connect().await {
            return Ok(stream);
        }
    }
    Err("the server restarted, and did not come back; vilu starts it".into())
}

/// Attached on `stream` until the server lets go, and why it did.
async fn attached(stream: UnixStream) -> Result<String> {
    let (mut reader, mut writer) = stream.into_split();
    let (cols, rows) = terminal::size()?;
    let screen = Screen::enter()?;
    super::send(&mut writer, &ToServer::Attach { cols, rows }).await?;

    // Reads apart from the loop below, where a read cut short by a key
    // would lose bytes.
    let (heard, mut hearing) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(message)) = super::receive::<ToClient>(&mut reader).await {
            if heard.send(message).is_err() {
                return;
            }
        }
    });

    let mut events = EventStream::new();
    let mut stdout = tokio::io::stdout();
    let farewell: Result<String> = loop {
        tokio::select! {
            event = events.next() => match event {
                Some(Ok(event)) => super::send(&mut writer, &ToServer::Event(event)).await?,
                Some(Err(err)) => break Err(err.into()),
                None => break Ok(String::new()),
            },
            message = hearing.recv() => match message {
                Some(ToClient::Frame(bytes)) => {
                    stdout.write_all(&bytes).await?;
                    stdout.flush().await?;
                }
                Some(ToClient::Bye(reason)) => break Ok(reason),
                Some(ToClient::Text(_) | ToClient::Error(_)) => {}
                None => break Ok("the server went away".to_string()),
            },
        }
    };
    drop(screen);
    farewell
}

/// Say whether the server is running, and what it holds.
pub fn list() -> Result {
    println!("{}", ask(ToServer::List)?);
    Ok(())
}

/// `vilu tab send|wait|capture|list`: the tabs, from outside them, as a script or
/// another tab's agent would.
pub fn tab(args: &[String]) -> Result {
    match (args.first().map(String::as_str), args.get(1)) {
        (Some("list"), _) => list(),
        (Some("send"), Some(tab)) => {
            let text = match &args[2..] {
                [] => piped().ok_or("nothing to send: give it, or pipe it in")?,
                words => words.join(" "),
            };
            let text = text.trim_end().to_string();
            ask(ToServer::TabSend {
                tab: tab.clone(),
                text,
            })
            .map(|_| ())
        }
        (Some("wait"), Some(tab)) => wait(tab),
        (Some("capture"), Some(tab)) => {
            let history = args[2..].iter().any(|arg| arg == "-a" || arg == "--all");
            let text = ask(ToServer::TabCapture {
                tab: tab.clone(),
                history,
            })?;
            println!("{text}");
            Ok(())
        }
        (Some("new"), _) => {
            // `[Agent] [dir]`: an agent's name starts with a capital, or
            // is a known one's where no folder has that name.
            let rest = &args[1..];
            let agent = |first: &String| {
                first.starts_with(|c: char| c.is_ascii_uppercase())
                    || (crate::agents::named(first).is_some() && !Path::new(first).is_dir())
            };
            let (agent, dir) = match rest.first() {
                Some(first) if agent(first) => (first.clone(), rest.get(1)),
                _ => (String::new(), rest.first()),
            };
            let here = env::current_dir()?;
            let dir = dir.map_or(here.clone(), |dir| here.join(dir));
            let dir = dir.canonicalize().unwrap_or(dir);
            println!("{}", ask(ToServer::TabNew { agent, dir })?);
            Ok(())
        }
        (Some("close"), Some(tab)) => {
            let force = args[2..].iter().any(|arg| arg == "-f" || arg == "--force");
            ask(ToServer::TabClose {
                tab: tab.clone(),
                force,
            })
            .map(|_| ())
        }
        _ => Err("tab new|send|wait|capture|close|list; vilu --help says how".into()),
    }
}

/// Until tab `tab`'s agent is no longer at work, then what it said. Waiting
/// for you, it ends with 2, so that a script can tell.
fn wait(tab: &str) -> Result {
    loop {
        let answer = ask(ToServer::TabState {
            tab: tab.to_string(),
        })?;
        let (state, said) = answer.split_once('\t').unwrap_or((&answer, ""));
        match state {
            "working" => std::thread::sleep(Duration::from_millis(300)),
            state => {
                if !said.is_empty() {
                    println!("{said}");
                }
                if state == "waiting" {
                    std::process::exit(2);
                }
                return Ok(());
            }
        }
    }
}

/// How long the server is waited for. It answers between two frames, so
/// one that has not by now is stuck, and a script waiting on it would
/// wait with no end.
const PATIENCE: Duration = Duration::from_secs(10);

/// The server's process, to name when it is stuck.
fn process(stream: &UnixStream) -> Option<i32> {
    stream.peer_cred().ok().and_then(|cred| cred.pid())
}

/// What `asked` of the server comes to, unless it takes longer than
/// `patience`. Nothing more can be asked of a server that is stuck, so its
/// process is named, to be stopped by hand.
async fn within<T>(
    server: Option<i32>,
    patience: Duration,
    asked: impl Future<Output = T>,
) -> Result<T> {
    tokio::time::timeout(patience, asked).await.map_err(|_| {
        match server {
            Some(pid) => format!(
                "the server is not answering; `kill {pid}` stops it, \
                 and vilu starts another with the tabs it had"
            ),
            None => "the server is not answering".to_string(),
        }
        .into()
    })
}

/// Send the server `message` on `stream`, and what it answers.
async fn answer(stream: &mut UnixStream, message: &ToServer) -> Result<String> {
    super::send(stream, message).await?;
    match super::receive(stream).await? {
        Some(ToClient::Text(text)) => Ok(text),
        Some(ToClient::Error(err)) => Err(err.into()),
        _ => Err("the server did not answer".into()),
    }
}

/// Send the server `message`, and what it answers.
fn ask(message: ToServer) -> Result<String> {
    runtime()?.block_on(async {
        let mut stream = connect().await.map_err(|_| "no server running")?;
        let server = process(&stream);
        within(server, PATIENCE, answer(&mut stream, &message)).await?
    })
}

/// `vilu restart`: a new server in place of the one running, started from
/// this binary, as after an upgrade. Its tabs open again and their agents
/// resume, so it waits until none is at work, unless `--now`.
pub fn restart(args: &[String]) -> Result {
    let now = args.iter().any(|arg| arg == "--now");
    let exe = env::current_exe()?;
    let mut waiting_for = String::new();
    loop {
        let answer = runtime()?.block_on(async {
            let mut stream = connect()
                .await
                .map_err(|_| "no server running; vilu starts one")?;
            let restart = ToServer::Restart {
                now,
                exe: exe.clone(),
            };
            let server = process(&stream);
            within(server, PATIENCE, async {
                super::send(&mut stream, &restart).await?;
                Ok::<_, Box<dyn std::error::Error>>(super::receive::<ToClient>(&mut stream).await)
            })
            .await?
        })?;
        match answer {
            Ok(Some(ToClient::Text(_))) => {
                println!("restarted; the tabs and their agents are back with vilu");
                return Ok(());
            }
            Ok(Some(ToClient::Error(working))) => {
                if working != waiting_for {
                    println!("waiting for {working} to finish (--now restarts anyway)");
                    waiting_for = working;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            // Older than restarting: it is stopped, and this one started.
            _ if now => {
                kill()?;
                runtime()?.block_on(connect_or_start())?;
                println!("restarted; the tabs and their agents are back with vilu");
                return Ok(());
            }
            _ => {
                return Err("the server running is too old to wait for its agents; \
                            vilu restart --now restarts it anyway, and they resume"
                    .into());
            }
        }
    }
}

/// Ask the server to stop, and every agent in it with it.
pub fn kill() -> Result {
    runtime()?.block_on(async {
        let mut stream = connect().await.map_err(|_| "no server running")?;
        let server = process(&stream);
        within(server, PATIENCE, async {
            super::send(&mut stream, &ToServer::Kill).await?;
            // It closes the socket once it has stopped.
            while let Ok(Some(_)) = super::receive::<ToClient>(&mut stream).await {}
            Ok(())
        })
        .await?
    })
}

/// Say what the agent in this tab is doing: `working`, `waiting` or `done`.
/// Run from an agent's hooks. Outside a vilu tab, or with the server gone,
/// it does nothing, so the same hooks do no harm anywhere else.
pub fn set_state(args: &[String]) -> Result {
    let state: State = args.first().map_or("", String::as_str).parse()?;
    let Some(tab) = std::env::var("VILU_TAB")
        .ok()
        .and_then(|tab| tab.parse().ok())
    else {
        return Ok(());
    };
    let said = said(&args[1..]);
    runtime()?.block_on(async {
        if let Ok(mut stream) = connect().await {
            let message = ToServer::SetState { tab, state, said };
            super::send(&mut stream, &message).await?;
        }
        Ok(())
    })
}

/// `vilu hook <agent> <state>`, run by an agent's hooks with what happened
/// as JSON on stdin: its state, as `set-state` says it, and its session,
/// to resume after a restart. `start` says the session alone: an agent
/// just started waits for nothing.
pub fn hook(args: &[String]) -> Result {
    let (Some(agent), Some(state)) = (args.first(), args.get(1)) else {
        return Err("hook claude|codex|opencode start|working|waiting|done".into());
    };
    let state: Option<State> = match state.as_str() {
        "start" => None,
        state => Some(state.parse()?),
    };
    let Some(tab) = std::env::var("VILU_TAB")
        .ok()
        .and_then(|tab| tab.parse().ok())
    else {
        return Ok(());
    };
    let json: serde_json::Value = piped()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    let session = crate::agents::session(agent, &json);
    // Only a question or a permission is waiting: Claude Code also notifies
    // that it sits idle, a minute after it is done, and of other things.
    let state = state.filter(|_| asks(&json));
    // At work, a tool says what it does; waiting, what it asks.
    let doing = doing(&json);
    let said = match (state, &doing) {
        (Some(State::Working), Some((text, _))) => Some(text.clone()),
        (Some(_), _) => said_in(&json),
        (None, _) => None,
    };
    let cwd = json["cwd"].as_str().map(PathBuf::from);
    let editing = doing.and_then(|(_, file)| file);
    runtime()?.block_on(async {
        if let Ok(mut stream) = connect().await {
            if let Some(session) = session {
                super::send(&mut stream, &ToServer::Session { tab, session }).await?;
            }
            if cwd.is_some() || editing.is_some() {
                let doing = ToServer::Doing { tab, cwd, editing };
                super::send(&mut stream, &doing).await?;
            }
            if let Some(state) = state {
                super::send(&mut stream, &ToServer::SetState { tab, state, said }).await?;
            }
        }
        Ok(())
    })
}

/// What a tool the JSON is about does, in a few words, and the file it
/// edits, if it does: Claude Code's tools say a path; Codex's patch says
/// the files it changes in it.
fn doing(json: &serde_json::Value) -> Option<(String, Option<PathBuf>)> {
    let tool = json["tool_name"].as_str()?;
    let input = &json["tool_input"];
    let text = |key: &str| input[key].as_str().filter(|text| !text.is_empty());
    let cwd = Path::new(json["cwd"].as_str().unwrap_or("/"));
    // Shown from the folder the agent is in.
    let shown = |path: &Path| path.strip_prefix(cwd).unwrap_or(path).display().to_string();
    let command = match &input["command"] {
        serde_json::Value::Array(words) => {
            let words: Vec<&str> = words.iter().filter_map(|word| word.as_str()).collect();
            Some(words.join(" "))
        }
        command => command.as_str().map(str::to_string),
    };
    let patched = command.as_deref().and_then(|patch| {
        patch.lines().find_map(|line| {
            ["*** Update File: ", "*** Add File: "]
                .iter()
                .find_map(|head| line.strip_prefix(head))
                .map(str::to_string)
        })
    });
    let edits = tool.contains("Edit") || tool.contains("Write") || patched.is_some();
    let path = (text("file_path")
        .or(text("notebook_path"))
        .map(str::to_string))
    .or(patched);
    let first = |text: &str| text.lines().next().unwrap_or_default().to_string();
    Some(match (path, command, text("pattern")) {
        (Some(path), ..) => {
            let path = cwd.join(path);
            match edits {
                true => (format!("editing {}", shown(&path)), Some(path)),
                false => (format!("reading {}", shown(&path)), None),
            }
        }
        (None, Some(command), _) => (format!("running {}", first(&command)), None),
        (None, None, Some(pattern)) => (format!("searching {}", first(pattern)), None),
        (None, None, None) => (tool.to_string(), None),
    })
}

/// Whether a notification, if the JSON is one, asks something of you.
fn asks(json: &serde_json::Value) -> bool {
    match json["notification_type"].as_str() {
        None => true,
        Some(kind) => [
            "permission_prompt",
            "elicitation_dialog",
            "agent_needs_input",
        ]
        .contains(&kind),
    }
}

/// What an agent's JSON says it said, in a line: its message, or what an
/// error was; else, for a permission, the tool and what it would do.
fn said_in(json: &serde_json::Value) -> Option<String> {
    let said = [
        "message",
        "last_assistant_message",
        "last-assistant-message",
        "error",
    ]
    .iter()
    .find_map(|key| json[key].as_str().map(str::to_string));
    let tool = || {
        let tool = json["tool_name"].as_str()?;
        let input = &json["tool_input"];
        let what = ["command", "file_path", "description"]
            .iter()
            .find_map(|key| input[key].as_str())
            .unwrap_or_default();
        Some(format!("{tool}: {what}"))
    };
    let text = said.or_else(tool)?;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

/// What an agent said with its state, in a line: Codex's `notify` gives
/// JSON as one more argument, Claude Code's hooks give it on stdin; other
/// words after the state are taken as they are.
fn said(rest: &[String]) -> Option<String> {
    let text = match rest {
        [] => piped()?,
        rest => rest.join(" "),
    };
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
        return said_in(&json);
    }
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().take(200).collect())
}

/// What was piped in, if anything is, within a moment: a hook that leaves
/// stdin open must not hold the agent up.
fn piped() -> Option<String> {
    use std::io::{IsTerminal, Read};
    if io::stdin().is_terminal() {
        return None;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let _ = io::stdin().take(1 << 20).read_to_string(&mut text);
        let _ = sender.send(text);
    });
    receiver.recv_timeout(Duration::from_millis(300)).ok()
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

async fn connect() -> io::Result<UnixStream> {
    UnixStream::connect(super::socket()).await
}

/// Connect to the server, or start one and connect to it.
async fn connect_or_start() -> Result<UnixStream> {
    if let Ok(stream) = connect().await {
        return Ok(stream);
    }
    let socket = super::socket();
    super::make_folder(&socket)?;
    let log = socket.with_file_name("server.log");
    Command::new(env::current_exe()?)
        .arg(crate::SERVE)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(&log)?)
        .spawn()?;
    for _ in 0..150 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if let Ok(stream) = connect().await {
            return Ok(stream);
        }
    }
    Err(format!("the server did not start; see {}", log.display()).into())
}

/// The terminal set up for a client, and put back as it was when dropped,
/// however the client ends.
struct Screen;

impl Screen {
    fn enter() -> io::Result<Screen> {
        terminal::enable_raw_mode()?;
        let screen = Screen;
        // The focus is said too: a tab is seen only by someone there.
        execute!(
            io::stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableFocusChange
        )?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            DisableFocusChange,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            crossterm::cursor::SetCursorStyle::DefaultUserShape,
            crossterm::cursor::Show
        );
        let _ = stdout.flush();
        let _ = terminal::disable_raw_mode();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_that_does_not_answer_is_not_waited_for_with_no_end() {
        let (mut ours, mut theirs) = UnixStream::pair().unwrap();
        // It hears the question, and says nothing.
        let patience = Duration::from_millis(50);
        let stuck = within(Some(42), patience, answer(&mut ours, &ToServer::List)).await;
        let said = stuck.expect_err("it was waited for").to_string();
        assert!(
            said.contains("not answering") && said.contains("kill 42"),
            "{said}"
        );
        assert_eq!(
            super::super::receive(&mut theirs).await.unwrap(),
            Some(ToServer::List)
        );

        // One that answers in time is heard.
        let tabs = ToClient::Text("0 tab(s)".into());
        super::super::send(&mut theirs, &tabs).await.unwrap();
        let heard = within(None, patience, answer(&mut ours, &ToServer::List)).await;
        assert_eq!(heard.unwrap().unwrap(), "0 tab(s)");
    }

    #[test]
    fn a_hook_says_what_waits_and_why() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        // Claude Code idle a minute after it is done asks nothing.
        assert!(!asks(&json(r#"{"notification_type": "idle_prompt"}"#)));
        assert!(asks(&json(r#"{"notification_type": "permission_prompt"}"#)));
        assert!(asks(&json(r#"{"tool_name": "Bash"}"#)));
        // A permission says the tool and what it would run.
        let codex = json(r#"{"tool_name": "Bash", "tool_input": {"command": "rm -rf x"}}"#);
        assert_eq!(said_in(&codex).unwrap(), "Bash: rm -rf x");
        let claude = json(r#"{"message": "Claude needs your permission", "tool_name": "Bash"}"#);
        assert_eq!(said_in(&claude).unwrap(), "Claude needs your permission");
        let failed = json(r#"{"error": "rate_limit"}"#);
        assert_eq!(said_in(&failed).unwrap(), "rate_limit");
    }

    #[test]
    fn a_tool_says_what_it_does_and_which_file_it_edits() {
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let doing = |text: &str| doing(&json(text)).unwrap();
        let edit = doing(
            r#"{"cwd": "/p", "tool_name": "Edit", "tool_input": {"file_path": "/p/src/a.rs"}}"#,
        );
        assert_eq!(
            edit,
            ("editing src/a.rs".into(), Some("/p/src/a.rs".into()))
        );
        let read =
            doing(r#"{"cwd": "/p", "tool_name": "Read", "tool_input": {"file_path": "b.rs"}}"#);
        assert_eq!(read, ("reading b.rs".into(), None));
        let bash = doing(r#"{"tool_name": "Bash", "tool_input": {"command": "cargo test\nls"}}"#);
        assert_eq!(bash.0, "running cargo test");
        let words = doing(r#"{"tool_name": "shell", "tool_input": {"command": ["ls", "-l"]}}"#);
        assert_eq!(words.0, "running ls -l");
        let grep = doing(r#"{"tool_name": "Grep", "tool_input": {"pattern": "fn main"}}"#);
        assert_eq!(grep.0, "searching fn main");
        // Codex's patch says the files it changes.
        let patch = doing(
            r#"{"cwd": "/p", "tool_name": "apply_patch", "tool_input": {"command": "*** Begin Patch\n*** Update File: src/c.rs\n@@"}}"#,
        );
        assert_eq!(
            patch,
            ("editing src/c.rs".into(), Some("/p/src/c.rs".into()))
        );
        assert!(super::doing(&json(r#"{"cwd": "/p"}"#)).is_none());
    }
}

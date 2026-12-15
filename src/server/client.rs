//! A client of the server: it sets up the terminal, sends keys, mouse and
//! size, and writes back the frames it receives.

use std::{
    env, fs,
    io::{self, Write},
    process::{Command, Stdio},
    time::Duration,
};

use crossterm::{
    event::{DisableBracketedPaste, EnableBracketedPaste, EventStream},
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use futures_util::StreamExt;
use tokio::{io::AsyncWriteExt, net::UnixStream, sync::mpsc};

use super::{ToClient, ToServer};
use crate::Result;
use crate::app::State;

/// Connect to the server, starting it first if nothing answers, and stay
/// attached until it detaches or the server stops.
pub fn attach() -> Result {
    runtime()?.block_on(async {
        let stream = connect_or_start().await?;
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
                    Some(ToClient::Text(_)) => {}
                    None => break Ok("the server went away".to_string()),
                },
            }
        };
        drop(screen);
        let reason = farewell?;
        if !reason.is_empty() {
            println!("[{reason}]");
        }
        Ok(())
    })
}

/// Say whether the server is running, and what it holds.
pub fn list() -> Result {
    runtime()?.block_on(async {
        let mut stream = connect().await.map_err(|_| "no server running")?;
        super::send(&mut stream, &ToServer::List).await?;
        match super::receive(&mut stream).await? {
            Some(ToClient::Text(text)) => {
                println!("{text}");
                Ok(())
            }
            _ => Err("the server did not answer".into()),
        }
    })
}

/// Ask the server to stop, and every agent in it with it.
pub fn kill() -> Result {
    runtime()?.block_on(async {
        let mut stream = connect().await.map_err(|_| "no server running")?;
        super::send(&mut stream, &ToServer::Kill).await?;
        // It closes the socket once it has stopped.
        while let Ok(Some(_)) = super::receive::<ToClient>(&mut stream).await {}
        Ok(())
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
    let said = state.and_then(|_| said_in(&json));
    runtime()?.block_on(async {
        if let Ok(mut stream) = connect().await {
            if let Some(session) = session {
                super::send(&mut stream, &ToServer::Session { tab, session }).await?;
            }
            if let Some(state) = state {
                super::send(&mut stream, &ToServer::SetState { tab, state, said }).await?;
            }
        }
        Ok(())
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
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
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
}

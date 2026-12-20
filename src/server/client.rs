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
use crate::args::{Flag, Usage};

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

/// A command's options, each written one way wherever it is taken.
const JSON: Flag = Flag::switch("--json", "");
const NOW: Flag = Flag::switch("--now", "");
const ANY: Flag = Flag::switch("--any", "");
const STAT: Flag = Flag::switch("--stat", "");
const ALL: Flag = Flag::switch("--all", "-a");
const FORCE: Flag = Flag::switch("--force", "-f");
const TIMEOUT: Flag = Flag::taking("--timeout", "", "a time, as 9m");
const PROMPT: Flag = Flag::taking("--prompt", "-p", "a prompt, or - to read it from stdin");
const WORKTREE: Flag = Flag::taking("--worktree", "-w", "a branch's name");

/// How a command that takes `flags`, and from `fewest` to `most` other
/// words, is called.
const fn usage(line: &'static str, flags: &'static [Flag], fewest: usize, most: usize) -> Usage {
    Usage {
        line,
        flags,
        rest: (fewest, most),
        text_after: None,
    }
}

const LS: Usage = usage("vilu ls [--json]", &[JSON], 0, 0);
const KILL: Usage = usage("vilu kill", &[], 0, 0);
const RESTART: Usage = usage("vilu restart [--now]", &[NOW], 0, 0);
const TAB: Usage = usage(
    "vilu tab new|send|wait|show|diff|capture|switch|close|list",
    &[],
    1,
    usize::MAX,
);
const NEW: Usage = usage(
    "vilu tab new [Agent] [dir] [-w branch] [-p prompt]",
    &[PROMPT, WORKTREE],
    0,
    2,
);
/// What follows the tab is the text, whatever it starts with.
const SEND: Usage = Usage {
    line: "vilu tab send <tab> [text]",
    flags: &[],
    rest: (1, usize::MAX),
    text_after: Some(1),
};
const WAIT: Usage = usage(
    "vilu tab wait <tab>... [--any] [--timeout 9m]",
    &[ANY, TIMEOUT],
    1,
    usize::MAX,
);
const SHOW: Usage = usage("vilu tab show <tab> [--json]", &[JSON], 1, 1);
const DIFF: Usage = usage("vilu tab diff <tab> [rev] [--stat]", &[STAT], 1, 2);
const CAPTURE: Usage = usage("vilu tab capture <tab> [-a]", &[ALL], 1, 1);
const SWITCH: Usage = usage("vilu tab switch <tab>", &[], 1, 1);
const CLOSE: Usage = usage("vilu tab close <tab> [-f]", &[FORCE], 1, 1);
const LIST: Usage = usage("vilu tab list [--json]", &[JSON], 0, 0);

/// `vilu ls`: say whether the server is running, and what it holds; with
/// `--json`, every tab for a program to read.
pub fn list(args: &[String]) -> Result {
    listed(&LS, args)
}

/// `vilu ls`, or `vilu tab list`, which is called as `usage` says.
fn listed(usage: &Usage, args: &[String]) -> Result {
    let text = match usage.given(args)?.has("--json") {
        true => ask(ToServer::Tabs).map_err(newer)?,
        false => ask(ToServer::List)?,
    };
    println!("{text}");
    Ok(())
}

/// What a server says of a message it does not know: nothing, and it
/// closes the socket.
const NO_ANSWER: &str = "the server did not answer";

/// The error of something only a newer server does, said as what to do
/// about it.
fn newer(err: Box<dyn std::error::Error>) -> Box<dyn std::error::Error> {
    match err.to_string() == NO_ANSWER {
        true => {
            "the server running is older than this vilu: vilu restart brings this one in".into()
        }
        false => err,
    }
}

/// Every tab as the server has it, or the error of a server older than
/// the question.
fn all_tabs() -> Result<serde_json::Value> {
    tabs()?.ok_or_else(|| newer(NO_ANSWER.into()))
}

/// Ask the server `message` about tab `tab`. A server older than ids takes
/// `%7` for a folder's name and finds no such tab: that is said as the
/// other things only a newer server does are.
fn ask_tab(tab: &str, message: ToServer) -> Result<String> {
    match ask(message) {
        Err(err) if tab.starts_with('%') && err.to_string() == format!("no tab {tab}") => {
            all_tabs()?;
            Err(err)
        }
        answer => answer,
    }
}

/// Every tab as the server has it; `None` from a server older than the
/// question.
fn tabs() -> Result<Option<serde_json::Value>> {
    match ask(ToServer::Tabs) {
        Ok(text) => Ok(Some(serde_json::from_str(&text)?)),
        Err(err) if err.to_string() == NO_ANSWER => Ok(None),
        Err(err) => Err(err),
    }
}

/// Of `tabs`, the one `name` names, as the server finds it: by its id as
/// `%7`, its number, or its folder's name if one tab has it.
fn find<'a>(tabs: &'a serde_json::Value, name: &str) -> Result<&'a serde_json::Value> {
    let all = tabs["tabs"].as_array().map_or(&[][..], Vec::as_slice);
    let by = |field: &str, number: Option<u64>| {
        all.iter()
            .find(|tab| number.is_some() && tab[field].as_u64() == number)
    };
    let found = match (name.strip_prefix('%'), name.parse::<u64>()) {
        (Some(id), _) => by("id", id.parse().ok()),
        (None, Ok(number)) => by("number", Some(number)),
        (None, Err(_)) => {
            let mut named = all.iter().filter(|tab| tab["name"].as_str() == Some(name));
            match (named.next(), named.next()) {
                (Some(_), Some(_)) => {
                    return Err(format!("more than one tab is {name}; give its number").into());
                }
                (found, _) => found,
            }
        }
    };
    found.ok_or_else(|| format!("no tab {name}").into())
}

/// The tab this runs in, if it runs in one: its id.
fn own() -> Option<usize> {
    env::var("VILU_TAB").ok()?.parse().ok()
}

/// Refuse `tab` if it is the one this runs in: an agent that sends to its
/// own tab types into its own prompt, and one that waits on it waits for
/// itself.
fn not_own(tab: &str) -> Result {
    let (Some(own), Some(tabs)) = (own(), tabs()?) else {
        return Ok(());
    };
    match find(&tabs, tab).is_ok_and(|found| found["id"].as_u64() == Some(own as u64)) {
        true => Err(format!("tab {tab} is your own, the one this runs in").into()),
        false => Ok(()),
    }
}

/// End with `code` after saying `err`, as `main` says an error.
fn end(code: i32, err: &dyn std::fmt::Display) -> ! {
    eprintln!("vilu: {err}");
    std::process::exit(code)
}

/// `9m`, `30s`, `2h`, or seconds alone.
fn duration(text: &str) -> Result<Duration> {
    let (number, unit) = match text.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((at, _)) => text.split_at(at),
        None => (text, "s"),
    };
    let each = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return Err(format!("not a time: {text}; as 30s, 9m or 2h").into()),
    };
    let number: u64 = number
        .parse()
        .map_err(|_| format!("not a time: {text}; as 30s, 9m or 2h"))?;
    Ok(Duration::from_secs(number.saturating_mul(each)))
}

/// What `vilu tab send` and `vilu tab new -p` read where the text is `-`,
/// and the first also where there is none: what is piped in.
fn read(text: Option<String>, nothing: &str) -> Result<String> {
    let text = match text {
        Some(text) if text != "-" => return Ok(text.trim_end().to_string()),
        _ => piped().ok_or(nothing)?,
    };
    // An empty pipe, as a command run by an agent often has, is nothing.
    match text.trim_end() {
        "" => Err(nothing.into()),
        text => Ok(text.to_string()),
    }
}

/// `vilu tab new|send|wait|show|diff|capture|switch|close|list`: the tabs, from
/// outside them, as a script or another tab's agent would.
pub fn tab(args: &[String]) -> Result {
    let rest = args.get(1..).unwrap_or_default();
    // Not taken apart here: what follows `send` may start with a dash.
    match args.first().map_or("", String::as_str) {
        "list" => listed(&LIST, rest),
        "send" => {
            let given = SEND.given(rest)?;
            let tab = &given.rest[0];
            not_own(tab)?;
            let text = match &given.rest[1..] {
                [] => None,
                words => Some(words.join(" ")),
            };
            let text = read(text, "nothing to send: give it, or pipe it in")?;
            let sent = ask_tab(
                tab,
                ToServer::TabSend {
                    tab: tab.clone(),
                    text,
                },
            );
            match sent {
                // As `tab wait` ends for a tab that needs the person.
                Err(err) if err.to_string().contains(crate::app::WAITS) => end(2, &err),
                sent => sent.map(|_| ()),
            }
        }
        "wait" => {
            let given = WAIT.given(rest)?;
            let timeout = given.value("--timeout").map(duration).transpose()?;
            for tab in &given.rest {
                not_own(tab)?;
            }
            wait(&given.rest, given.has("--any"), timeout)
        }
        "show" => {
            let given = SHOW.given(rest)?;
            let tabs = all_tabs()?;
            let found = find(&tabs, &given.rest[0])?;
            match given.has("--json") {
                true => println!("{found}"),
                false => print!("{}", shown(found)),
            }
            Ok(())
        }
        "diff" => {
            let given = DIFF.given(rest)?;
            let tab = &given.rest[0];
            let tabs = all_tabs()?;
            let cwd = find(&tabs, tab)?["cwd"].as_str().unwrap_or_default();
            let rev = given.rest.get(1).map(String::as_str);
            diff(tab, Path::new(cwd), rev, given.has("--stat"))
        }
        "capture" => {
            let given = CAPTURE.given(rest)?;
            let tab = &given.rest[0];
            let capture = ToServer::TabCapture {
                tab: tab.clone(),
                history: given.has("--all"),
            };
            println!("{}", ask_tab(tab, capture)?);
            Ok(())
        }
        "new" => {
            let given = NEW.given(rest)?;
            let prompt = match given.value("--prompt") {
                Some(text) => Some(read(
                    Some(text.to_string()),
                    "nothing to read the prompt from: pipe it in",
                )?),
                None => None,
            };
            // `[Agent] [dir]`: an agent's name starts with a capital, or
            // is a known one's where no folder has that name.
            let agent = |first: &String| {
                first.starts_with(|c: char| c.is_ascii_uppercase())
                    || (crate::agents::named(first).is_some() && !Path::new(first).is_dir())
            };
            let (agent, dir) = match &given.rest[..] {
                [first, dir] if agent(first) => (first.clone(), Some(dir)),
                [first] if agent(first) => (first.clone(), None),
                // Two folders, or the agent after its folder.
                [_, extra] => {
                    return Err(format!("unexpected argument {extra}; usage: {}", NEW.line).into());
                }
                rest => (String::new(), rest.first()),
            };
            let here = env::current_dir()?;
            let dir = dir.map_or(here.clone(), |dir| here.join(dir));
            let dir = dir.canonicalize().unwrap_or(dir);
            // A worktree is made here, not by the server: git can take a
            // while, and the server does one thing at a time.
            let dir = match given.value("--worktree") {
                Some(branch) => crate::git::worktree(&dir, branch)?,
                None => dir,
            };
            let open = ToServer::TabOpen {
                agent: agent.clone(),
                dir: dir.clone(),
                prompt: prompt.clone(),
                parent: own(),
            };
            let opened = match ask(open) {
                // A server older than prompts still opens a tab, and says
                // its number. A prompt sent after it could land anywhere.
                Err(err) if err.to_string() == NO_ANSWER && prompt.is_none() => {
                    ask(ToServer::TabNew { agent, dir })
                }
                opened => opened.map_err(newer),
            };
            println!("{}", opened?);
            Ok(())
        }
        "switch" => {
            let given = SWITCH.given(rest)?;
            let tab = &given.rest[0];
            let switch = ToServer::TabSwitch { tab: tab.clone() };
            ask_tab(tab, switch).map_err(newer).map(|_| ())
        }
        "close" => {
            let given = CLOSE.given(rest)?;
            let tab = &given.rest[0];
            not_own(tab)?;
            let close = ToServer::TabClose {
                tab: tab.clone(),
                force: given.has("--force"),
            };
            ask_tab(tab, close).map(|_| ())
        }
        "" => TAB.given(&[]).map(|_| ()),
        other => Err(TAB.unknown("tab", other)),
    }
}

/// Until none of `tabs`' agents is at work, or with `any` until one is
/// not; then each one's state and what it said. It ends with 2 if one waits
/// for you, 3 if one closed or its agent left before it was done, and 4 if
/// `timeout` passed first, so that a script can tell.
fn wait(tabs: &[String], any: bool, timeout: Option<Duration>) -> Result {
    let start = std::time::Instant::now();
    // The tabs that were there when last asked: one of them gone has
    // closed, where one never there was misnamed.
    let mut there = vec![false; tabs.len()];
    loop {
        let mut states = Vec::new();
        for (at, tab) in tabs.iter().enumerate() {
            let asked = ask_tab(tab, ToServer::TabState { tab: tab.clone() });
            let answer = match asked {
                Ok(answer) => answer,
                Err(err) if there[at] && err.to_string().starts_with("no tab") => {
                    "closed\tthe tab closed".into()
                }
                Err(err) => return Err(err),
            };
            there[at] = true;
            let (state, said) = answer.split_once('\t').unwrap_or((&answer, ""));
            states.push((state.to_string(), said.to_string()));
        }
        let working = states
            .iter()
            .filter(|(state, _)| state == "working")
            .count();
        let over = match any {
            true => working < tabs.len(),
            false => working == 0,
        };
        let late = timeout.is_some_and(|timeout| start.elapsed() >= timeout);
        if !over && !late {
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        match (tabs, &states[..]) {
            // One tab: what it said, as before there could be more.
            ([_], [(_, said)]) if !said.is_empty() => println!("{said}"),
            ([_], _) => {}
            _ => {
                for (tab, (state, said)) in tabs.iter().zip(&states) {
                    println!("{tab}\t{state}\t{said}");
                }
            }
        }
        let has = |wanted: &[&str]| {
            states
                .iter()
                .any(|(state, _)| wanted.contains(&state.as_str()))
        };
        let code = match () {
            _ if has(&["waiting"]) => 2,
            _ if has(&["closed", "exited"]) => 3,
            _ if !over => 4,
            _ => return Ok(()),
        };
        std::process::exit(code);
    }
}

/// What `vilu tab show` says of a tab, from what the server says of it.
fn shown(tab: &serde_json::Value) -> String {
    let text = |field: &str| tab[field].as_str().unwrap_or_default();
    let mut lines = vec![format!(
        "tab %{}, number {}: {}",
        tab["id"],
        tab["number"],
        text("name")
    )];
    let since = tab["since"].as_u64().map(|secs| format!(" for {secs}s"));
    lines.push(match text("agent") {
        "" => format!("state: {}", text("state")),
        agent => format!(
            "agent: {agent}, {}{}",
            text("state"),
            since.unwrap_or_default()
        ),
    });
    if !text("said").is_empty() {
        lines.push(format!("said: {}", text("said")));
    }
    lines.push(format!("folder: {}", text("cwd")));
    if let Some(parent) = tab["parent"].as_u64() {
        lines.push(format!("opened by: %{parent}"));
    }
    let git = &tab["git"];
    if let Some(branch) = git["branch"].as_str() {
        lines.push(match git["base"].as_str() {
            Some(base) => format!("branch: {branch}, compared with {base}"),
            None => format!("branch: {branch}"),
        });
        for file in git["files"].as_array().into_iter().flatten() {
            let (status, path) = (&file["status"], &file["path"]);
            lines.push(format!(
                "{} {}",
                status.as_str().unwrap_or_default(),
                path.as_str().unwrap_or_default()
            ));
        }
    }
    lines.join("\n") + "\n"
}

/// `vilu tab diff`: what changed in the repository tab `tab` is in, since
/// its branch left the main one or since `rev`, as `:changes` counts it:
/// committed or not, and the files git does not know yet. Git writes it.
fn diff(tab: &str, cwd: &Path, rev: Option<&str>, stat: bool) -> Result {
    let git = crate::git::probe(cwd, rev)
        .ok_or_else(|| format!("tab {tab} is not in a git repository"))?;
    // One that is no commit there would be left out, and the diff be
    // since the main branch, as if none was given.
    if let Some(rev) = rev.filter(|rev| !crate::git::is_commit(&git.root, rev)) {
        return Err(format!("no commit {rev} in tab {tab}'s repository").into());
    }
    let run = |args: &[&str]| {
        let mut command = Command::new("git");
        command.arg("-C").arg(&git.root);
        command.args(["--no-pager", "-c", "core.quotePath=false", "diff"]);
        if stat {
            command.arg("--stat");
        }
        command.args(args).env("GIT_OPTIONAL_LOCKS", "0").status()
    };
    run(&[git.against.as_deref().unwrap_or("--cached")])?;
    // Untracked, each is all additions; git says a difference found this
    // way as a failure.
    for file in git.files.iter().filter(|file| file.status == '?') {
        run(&["--no-index", "--", "/dev/null", &file.path])?;
    }
    Ok(())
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
        _ => Err(NO_ANSWER.into()),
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
    let now = RESTART.given(args)?.has("--now");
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
                stop()?;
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

/// `vilu kill`: stop the server, and every agent in it with it.
pub fn kill(args: &[String]) -> Result {
    KILL.given(args)?;
    stop()
}

/// Ask the server to stop.
fn stop() -> Result {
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
    fn a_tab_is_found_by_its_id_its_number_or_its_folder_as_the_server_finds_it() {
        let tabs = serde_json::json!({"tabs": [
            {"id": 4, "number": 1, "name": "api"},
            {"id": 7, "number": 2, "name": "web"},
            {"id": 9, "number": 3, "name": "web"},
        ]});
        let id = |name: &str| find(&tabs, name).map(|tab| tab["id"].as_u64().unwrap());
        let wrong = |name: &str| id(name).unwrap_err().to_string();
        assert_eq!(id("%7").unwrap(), 7);
        assert_eq!(id("2").unwrap(), 7);
        assert_eq!(id("api").unwrap(), 4);
        // An id is not a number, nor a number an id.
        for none in ["%2", "4", "0", "%", "%web", "nowhere", "", "-1"] {
            assert_eq!(wrong(none), format!("no tab {none}"));
        }
        assert_eq!(wrong("web"), "more than one tab is web; give its number");
    }

    #[test]
    fn a_time_is_seconds_minutes_or_hours() {
        let secs = |text: &str| duration(text).map(|time| time.as_secs());
        assert_eq!(secs("90").unwrap(), 90);
        assert_eq!(secs("30s").unwrap(), 30);
        assert_eq!(secs("9m").unwrap(), 540);
        assert_eq!(secs("2h").unwrap(), 7200);
        for wrong in ["", "m", "9 m", "1d", "-5", "1.5m"] {
            let said = secs(wrong).unwrap_err().to_string();
            assert_eq!(said, format!("not a time: {wrong}; as 30s, 9m or 2h"));
        }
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

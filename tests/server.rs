//! The server and its commands, driven through the binary and its socket.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    thread::sleep,
    time::{Duration, Instant},
};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use tokio::net::UnixStream;
use vilu::server::{ToClient, ToServer, receive, send};

const BINARY: &str = env!("CARGO_BIN_EXE_vilu");

/// A socket of the test's own, so a server someone is using is left alone.
fn socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vilu-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("socket")
}

fn run(socket: &Path, args: &[&str]) -> Output {
    run_in(socket, None, args)
}

/// As run from inside tab `tab`, or from outside vilu with `None`, even
/// when the tests run in a vilu tab.
fn run_in(socket: &Path, tab: Option<usize>, args: &[&str]) -> Output {
    let mut command = Command::new(BINARY);
    command.args(args).env("VILU_SOCKET", socket);
    match tab {
        Some(tab) => command.env("VILU_TAB", tab.to_string()),
        None => command.env_remove("VILU_TAB"),
    };
    command.output().unwrap()
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

/// A server the test started, stopped if the test ends early.
struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    /// A server whose tabs run `agent`, a shell command line: it is put in
    /// a script that stands for the shell, which is what a tab runs.
    fn start(socket: &Path, agent: &str) -> Server {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let folder = socket.parent().unwrap();
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)
            .unwrap();
        let shell = folder.join("shell");
        std::fs::write(&shell, format!("#!/bin/sh\n{agent}\n")).unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let child = Command::new(BINARY)
            .arg("__serve")
            .env("VILU_SOCKET", socket)
            .env("SHELL", &shell)
            // Its saved tabs are its own, not those of the person testing.
            .env("XDG_STATE_HOME", folder)
            // Nor is its config.
            .env("XDG_CONFIG_HOME", folder)
            .spawn()
            .unwrap();
        let start = Instant::now();
        while std::os::unix::net::UnixStream::connect(socket).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the server did not start"
            );
            sleep(Duration::from_millis(20));
        }
        Server(child)
    }

    /// Whether it exits within a few seconds.
    fn exits(&mut self) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if self.0.try_wait().unwrap().is_some() {
                return true;
            }
            sleep(Duration::from_millis(20));
        }
        false
    }
}

/// Another server for the tabs the one at `socket` keeps, listening at
/// `at`: what it said once it left.
fn serve_again(socket: &Path, at: &Path) -> Output {
    let folder = socket.parent().unwrap();
    let mut server = Command::new(BINARY)
        .arg("__serve")
        .env("VILU_SOCKET", at)
        .env("XDG_STATE_HOME", folder)
        .env("XDG_CONFIG_HOME", folder)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // One that stays, where it should have left, is stopped: the test
    // fails on what it said, and does not wait for it for ever.
    let start = Instant::now();
    while server.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(5) {
            let _ = server.kill();
        }
        sleep(Duration::from_millis(20));
    }
    server.wait_with_output().unwrap()
}

/// A window attached at this size.
async fn attach(socket: &Path, cols: u16, rows: u16) -> UnixStream {
    let mut window = UnixStream::connect(socket).await.unwrap();
    send(&mut window, &ToServer::Attach { cols, rows })
        .await
        .unwrap();
    window
}

/// A window attached to a server with no tab yet, and the first tab opened
/// from the start screen.
async fn first_tab(socket: &Path, cols: u16, rows: u16) -> UnixStream {
    let mut window = attach(socket, cols, rows).await;
    type_text(&mut window, ":tabnew").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    window
}

/// The text in frames, without escape codes or spaces: a blank cell is
/// skipped over with a cursor move rather than written.
fn letters(frames: &str) -> String {
    let mut out = String::new();
    let mut chars = frames.chars();
    while let Some(c) = chars.next() {
        match c {
            // A CSI sequence ends at its first letter-like byte.
            '\x1b' => {
                if chars.next() == Some('[') {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
            }
            c if !c.is_whitespace() => out.push(c),
            _ => {}
        }
    }
    out
}

/// Read frames until the text that has arrived holds `wanted`.
async fn frames_until(window: &mut UnixStream, wanted: &str) {
    frames_until_all(window, &[wanted]).await;
}

/// Read frames until the text that has arrived holds all of `wanted`.
async fn frames_until_all(window: &mut UnixStream, wanted: &[&str]) {
    let mut seen = String::new();
    while !wanted
        .iter()
        .all(|wanted| letters(&seen).contains(&letters(wanted)))
    {
        let message = tokio::time::timeout(Duration::from_secs(5), receive(window)).await;
        let Ok(message) = message else {
            panic!("no {wanted:?} in time, having seen {seen:?}");
        };
        match message.unwrap() {
            Some(ToClient::Frame(bytes)) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            other => panic!("expected a frame, got {other:?}, having seen {seen:?}"),
        }
    }
}

/// Wait for frames whose bytes, escapes and all, hold everything `wanted`.
async fn bytes_until(window: &mut UnixStream, wanted: &[&str]) {
    let mut seen = String::new();
    while !wanted.iter().all(|wanted| seen.contains(wanted)) {
        let message = tokio::time::timeout(Duration::from_secs(5), receive(window)).await;
        let Ok(Ok(Some(ToClient::Frame(bytes)))) = message else {
            panic!("no {wanted:?} in time, having seen {seen:?}");
        };
        seen.push_str(&String::from_utf8_lossy(&bytes));
    }
}

async fn press(window: &mut UnixStream, code: KeyCode, modifiers: KeyModifiers) {
    let key = Event::Key(KeyEvent::new(code, modifiers));
    send(window, &ToServer::Event(key)).await.unwrap();
}

async fn type_text(window: &mut UnixStream, text: &str) {
    for c in text.chars() {
        press(window, KeyCode::Char(c), KeyModifiers::NONE).await;
    }
}

/// The last message before the server closes the window's socket.
async fn last_message(window: &mut UnixStream) -> Option<ToClient> {
    let mut last = None;
    while let Ok(Some(message)) = receive::<ToClient>(window).await {
        last = Some(message);
    }
    last
}

#[tokio::test]
async fn a_window_attaches_and_is_told_when_the_server_stops() {
    let socket = socket("attach");
    assert!(text(&run(&socket, &["ls"])).contains("no server running"));
    assert!(text(&run(&socket, &["kill"])).contains("no server running"));

    let mut server = Server::start(&socket, "echo ready; cat");
    assert!(text(&run(&socket, &["ls"])).contains("0 client(s) attached, 0 tab(s)"));

    // The first client finds the start screen; `:tabnew` starts an agent.
    let mut window = attach(&socket, 70, 16).await;
    frames_until(&mut window, "VILU").await;
    assert!(text(&run(&socket, &["ls"])).contains("1 client(s) attached, 0 tab(s)"));
    type_text(&mut window, ":tabnew").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "ready").await;
    assert!(text(&run(&socket, &["ls"])).contains("1 client(s) attached, 1 tab(s)"));

    // A second server finds the first and leaves.
    assert!(text(&serve_again(&socket, &socket)).contains("already running"));

    assert!(run(&socket, &["kill"]).status.success());
    let last = last_message(&mut window).await;
    assert_eq!(last, Some(ToClient::Bye("the server stopped".into())));
    assert!(server.exits(), "the server did not stop");
    assert!(!socket.exists());
    assert!(text(&run(&socket, &["ls"])).contains("no server running"));
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn the_agent_takes_the_size_of_the_window() {
    let socket = socket("resize");
    // It says its size when it starts, and each time it changes.
    let agent = "trap 'stty size' WINCH; stty size; while :; do sleep 0.05; done";
    let mut server = Server::start(&socket, agent);
    let mut window = first_tab(&socket, 70, 16).await;
    // All but the tab row, the blank row, the statusline, the command line
    // and the side column.
    frames_until(&mut window, "12 38").await;
    let resize = Event::Resize(90, 20);
    send(&mut window, &ToServer::Event(resize)).await.unwrap();
    frames_until(&mut window, "16 58").await;
    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn the_agent_keeps_running_after_its_window_detaches() {
    let socket = socket("detach");
    let mut server = Server::start(&socket, "cat");
    let mut window = first_tab(&socket, 70, 16).await;
    // With Enter, `cat` says it back in one piece: the echo of each key
    // may come in frames of its own, with other text between them.
    type_text(&mut window, "hello").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "hello").await;

    // Ctrl-w N leaves typing; :detach leaves the server.
    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    press(&mut window, KeyCode::Char('N'), KeyModifiers::SHIFT).await;
    type_text(&mut window, ":detach").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(
        last_message(&mut window).await,
        Some(ToClient::Bye("detached".into()))
    );
    assert!(text(&run(&socket, &["ls"])).contains("0 client(s) attached, 1 tab(s)"));

    // A new window finds the agent's screen as it was, and it still listens.
    let mut window = attach(&socket, 70, 16).await;
    frames_until(&mut window, "hello").await;
    type_text(&mut window, " again").await;
    frames_until(&mut window, "again").await;

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn tabnew_with_an_agent_types_its_command_to_the_new_shell() {
    let socket = socket("start");
    let mut server = Server::start(&socket, "exec sh -i");
    // The config is read again on the server's half-second tick.
    let config = socket.parent().unwrap().join("vilu");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[agents]\nHello = \"echo QZX''J9 WKQZ8\"\n",
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(800)).await;
    let mut window = first_tab(&socket, 70, 16).await;
    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    press(&mut window, KeyCode::Char('N'), KeyModifiers::SHIFT).await;
    type_text(&mut window, ":tabnew Hello").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    // What the shell said, not what was typed to it; in letters the start
    // screen has none of, as a frame leaves out a cell that is unchanged.
    frames_until(&mut window, "QZXJ9 WKQZ8").await;
    assert!(text(&run(&socket, &["ls"])).contains("2 tab(s)"));

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn q_closes_a_tab_only_when_its_shell_is_at_its_prompt() {
    let socket = socket("quit");
    let mut server = Server::start(&socket, "exec sh -i");
    let mut window = first_tab(&socket, 70, 16).await;
    // The program says it started once it is in front: the quotes keep
    // the line typed from saying so too.
    type_text(&mut window, "sh -c \"echo st''arted; exec sleep 30\"").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "started").await;

    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    press(&mut window, KeyCode::Char('N'), KeyModifiers::SHIFT).await;
    type_text(&mut window, ":q").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "Still running").await;
    assert!(text(&run(&socket, &["ls"])).contains("1 tab(s)"));

    // :q! stops it, and with the last tab closed the server stops.
    type_text(&mut window, ":q!").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    assert_eq!(
        last_message(&mut window).await,
        Some(ToClient::Bye("the server stopped".into()))
    );
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn an_agent_that_exits_closes_its_tab_and_tabnew_starts_another() {
    let socket = socket("exit");
    let mut server = Server::start(&socket, "read line; echo got $line; sleep 0.2");
    let mut window = first_tab(&socket, 70, 16).await;
    type_text(&mut window, "one").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "got one").await;
    frames_until(&mut window, "the agent exited").await;
    assert!(text(&run(&socket, &["ls"])).contains("0 tab(s)"));

    type_text(&mut window, ":tabnew").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    type_text(&mut window, "two").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    frames_until(&mut window, "got two").await;

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn tabnew_starts_an_agent_in_a_folder_and_gt_goes_back() {
    let socket = socket("tabs");
    let mut server = Server::start(&socket, "echo $(pwd) is here; cat");
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "1 vilu").await;

    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    type_text(&mut window, "N:tabnew /tmp").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    // Only the cells that differ from the other tab's screen may be sent:
    // the first "/" is the same in both.
    frames_until_all(&mut window, &["tmp is here", "2 tmp"]).await;
    assert!(text(&run(&socket, &["ls"])).contains("2 tab(s)"));

    // Back on the first tab, its own agent's screen.
    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    type_text(&mut window, "Ngt").await;
    let here = &env!("CARGO_MANIFEST_DIR")[1..];
    frames_until(&mut window, here).await;

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn the_cursor_is_a_block_when_keys_are_ours() {
    let socket = socket("cursor");
    let mut server = Server::start(&socket, "cat");
    let mut window = first_tab(&socket, 80, 16).await;
    bytes_until(&mut window, &["\x1b[0 q"]).await;
    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    type_text(&mut window, "N").await;
    bytes_until(&mut window, &["\x1b[2 q"]).await;
    type_text(&mut window, "i").await;
    bytes_until(&mut window, &["\x1b[0 q"]).await;

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn an_agent_sets_its_state_from_its_tab_or_its_progress_bar() {
    let socket = socket("set-state");
    // The tab's program reports as an agent's hook would, from inside it,
    // then prints a progress bar that says it is done.
    let mut server = Server::start(
        &socket,
        &format!(
            "echo tab $VILU_TAB; {BINARY} set-state working; read _; printf '\\033]9;4;0\\007'; cat"
        ),
    );
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "tab 0").await;
    let ls = |socket: &Path| text(&run(socket, &["ls"]));
    let until = |socket: &Path, wanted: bool| {
        let start = Instant::now();
        while ls(socket).contains("working") != wanted {
            assert!(start.elapsed() < Duration::from_secs(5), "{}", ls(socket));
            sleep(Duration::from_millis(20));
        }
    };
    until(&socket, true);
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    until(&socket, false);
    assert!(
        run_in(&socket, Some(0), &["set-state", "working"])
            .status
            .success()
    );
    until(&socket, true);
    // From the tab, done; from outside any tab, nothing, and no error.
    assert!(
        run_in(&socket, Some(0), &["set-state", "done"])
            .status
            .success()
    );
    assert!(!ls(&socket).contains("working"));
    assert!(
        run_in(&socket, None, &["set-state", "waiting"])
            .status
            .success()
    );
    assert!(!ls(&socket).contains("waiting"));
    assert!(
        !run_in(&socket, Some(0), &["set-state", "lost"])
            .status
            .success()
    );
    // What it said with it: Codex's JSON as one more argument, Claude
    // Code's on stdin, and only its first line.
    let codex =
        r#"{"type":"agent-turn-complete","last-assistant-message":"Renamed it.\nAll tests pass."}"#;
    assert!(
        run_in(&socket, Some(0), &["set-state", "done", codex])
            .status
            .success()
    );
    assert!(ls(&socket).contains("Renamed it."));
    assert!(!ls(&socket).contains("All tests pass"));
    let mut claude = Command::new(BINARY)
        .args(["set-state", "waiting"])
        .env("VILU_SOCKET", &socket)
        .env("VILU_TAB", "0")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let notification = r#"{"hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}"#;
    use std::io::Write;
    claude
        .stdin
        .take()
        .unwrap()
        .write_all(notification.as_bytes())
        .unwrap();
    assert!(claude.wait().unwrap().success());
    let listed = ls(&socket);
    assert!(
        listed.contains("waiting") && listed.contains("Claude needs your permission to use Bash"),
        "{listed}"
    );
    // Back at work, what it said is old.
    assert!(
        run_in(&socket, Some(0), &["set-state", "working"])
            .status
            .success()
    );
    assert!(!ls(&socket).contains("permission"));
    // Nor does vilu attach inside one of its own tabs.
    let inside = run_in(&socket, Some(0), &[]);
    assert!(text(&inside).contains("already in a vilu tab"));

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn an_agent_reports_its_status_with_osc_7501_and_its_screen_is_captured() {
    let socket = socket("osc7501");
    // The program asks whether the terminal hears OSC 7501, shows what came
    // back, then reports as Claude Code does, a step per Enter.
    let mut server = Server::start(
        &socket,
        "stty raw -echo; printf '\\033]7501;?\\007'; \
         r=$(dd bs=1 count=10 2>/dev/null | od -An -c | tr -d ' \\n'); stty sane; \
         echo \"reply:$r\"; printf '\\033]7501;state=working\\007'; read _; \
         printf '\\033]7501;state=blocked:kind=permission:msg=QWxsb3cgQmFzaD8\\007'; read _; \
         printf '\\033]7501;state=idle\\007'; cat",
    );
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "reply:033]7501;?033\\").await;
    let ls = |socket: &Path| text(&run(socket, &["ls"]));
    let until = |socket: &Path, wanted: &str, there: bool| {
        let start = Instant::now();
        while ls(socket).contains(wanted) != there {
            assert!(start.elapsed() < Duration::from_secs(5), "{}", ls(socket));
            sleep(Duration::from_millis(20));
        }
    };
    until(&socket, "working", true);
    // The screen as text, without the blank rows under it.
    let captured = text(&run(&socket, &["tab", "capture", "1"]));
    assert_eq!(captured.trim_end(), "reply:033]7501;?033\\", "{captured}");
    assert!(!text(&run(&socket, &["tab", "capture", "9"])).contains("reply"));

    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    until(&socket, "Allow Bash?", true);
    assert!(ls(&socket).contains("waiting"));
    // Waited on, it needs you: 2, and why.
    let waited = run(&socket, &["tab", "wait", "1"]);
    assert_eq!(waited.status.code(), Some(2));
    assert!(text(&waited).contains("Allow Bash?"));

    // Idle: neither working nor waiting, and nothing is said.
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    until(&socket, "waiting", false);
    assert!(!ls(&socket).contains("Allow Bash?"));
    assert!(run(&socket, &["tab", "wait", "1"]).status.success());

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn a_notification_out_of_sight_marks_its_tab_and_rings_the_client() {
    let socket = socket("notify");
    let mut server = Server::start(&socket, "sleep 1; printf '\\033]9;done\\007'; cat");
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "1 vilu").await;
    // To a second tab, so the first is out of sight when it notifies.
    press(&mut window, KeyCode::Char('w'), KeyModifiers::CONTROL).await;
    type_text(&mut window, "N:tabnew").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;

    // The first tab filled in amber, and a bell for the client's terminal.
    bytes_until(&mut window, &["48;5;179m 1 ", "\x07"]).await;

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn there_is_one_server_for_the_saved_tabs_and_it_puts_its_socket_back() {
    let socket = socket("only");
    let folder = socket.parent().unwrap().to_path_buf();
    let mut server = Server::start(&socket, "cat");

    // By another socket it would not find the first, and would open the
    // same tabs: what vilu keeps is locked, so it leaves.
    let other = folder.join("other");
    let second = serve_again(&socket, &other);
    assert!(!second.status.success());
    assert!(
        text(&second).contains("already running"),
        "{}",
        text(&second)
    );
    assert!(!other.exists());

    // The socket taken away, as by what tidies /tmp: the server is reached
    // again, and a server started meanwhile has not taken its place.
    std::fs::remove_file(&socket).unwrap();
    assert!(text(&serve_again(&socket, &socket)).contains("already running"));
    let start = Instant::now();
    while !text(&run(&socket, &["ls"])).contains("0 tab(s)") {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the socket was not put back"
        );
        sleep(Duration::from_millis(50));
    }
    let ls = text(&run(&socket, &["ls"]));
    assert!(ls.contains(&format!("server {},", server.0.id())), "{ls}");

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn a_server_told_to_stop_by_the_system_says_so_and_keeps_its_tabs() {
    let socket = socket("signal");
    let folder = socket.parent().unwrap().to_path_buf();
    let mut server = Server::start(&socket, "echo ready; cat");
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "ready").await;
    // Saved, as it is twice a second.
    let state = folder.join("vilu/tabs");
    let start = Instant::now();
    while !std::fs::read_to_string(&state).is_ok_and(|tabs| tabs.lines().count() == 2) {
        assert!(start.elapsed() < Duration::from_secs(5), "not saved");
        sleep(Duration::from_millis(50));
    }
    let saved = std::fs::read_to_string(&state).unwrap();

    // As a shutdown does, and `kill` with no more said.
    let pid = server.0.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-TERM", &pid])
            .status()
            .unwrap()
            .success()
    );
    let last = last_message(&mut window).await;
    assert_eq!(last, Some(ToClient::Bye("the server stopped".into())));
    assert!(server.exits(), "the server did not stop");
    assert!(!socket.exists());
    // The tab is there to open again.
    assert_eq!(std::fs::read_to_string(&state).unwrap(), saved);
    let _ = std::fs::remove_dir_all(&folder);
}

/// A server whose tabs run a shell with job control, as a person's does,
/// and whose config has these agents: each a name and the script it runs.
/// `$VILU` in a script is this binary.
fn server_with_agents(socket: &Path, agents: &[(&str, &str)]) -> Server {
    use std::os::unix::fs::PermissionsExt;
    let server = Server::start(socket, "exec sh -i");
    let folder = socket.parent().unwrap();
    let mut config = String::from("[agents]\n");
    for (name, script) in agents {
        let file = folder.join(format!("{name}.sh"));
        let script = script.replace("$VILU", BINARY);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        config.push_str(&format!("{name} = \"{}\"\n", file.display()));
    }
    std::fs::create_dir_all(folder.join("vilu")).unwrap();
    std::fs::write(folder.join("vilu/config.toml"), config).unwrap();
    // The config is read again on the server's half-second tick.
    sleep(Duration::from_millis(800));
    server
}

/// What a command printed, without the line's end: a tab's id, say.
fn said(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Every tab, as `vilu ls --json` says them.
fn tabs(socket: &Path) -> Vec<serde_json::Value> {
    let json: serde_json::Value =
        serde_json::from_str(&said(&run(socket, &["ls", "--json"]))).expect("ls --json is JSON");
    json["tabs"].as_array().unwrap().clone()
}

/// An agent that takes a second to start, then a prompt as a paste, says
/// what it got, works for a second and is done.
const SLOW: &str = "sleep 1; printf '\\033[?2004h'; read line; echo \"got: $line\"; \
                    $VILU set-state working; sleep 1; $VILU set-state done All done; cat";

#[test]
fn a_tab_is_opened_with_a_prompt_its_agent_gets_once_it_can_take_it() {
    let socket = socket("prompt");
    let mut server = server_with_agents(&socket, &[("Slow", SLOW)]);

    let opened = run(&socket, &["tab", "new", "Slow", "-p", "do the thing"]);
    let tab = said(&opened);
    assert_eq!(tab, "%0", "{}", text(&opened));
    // Until the agent has it, it is starting, which is working to one who
    // waits; and nothing else is sent meanwhile.
    let first = &tabs(&socket)[0];
    assert_eq!(first["state"], "starting");
    assert_eq!(
        (&first["agent"], &first["number"]),
        (&"Slow".into(), &1.into())
    );
    assert!(text(&run(&socket, &["tab", "send", &tab, "too soon"])).contains("is working"));
    // Not yet: 4.
    let waited = run(&socket, &["tab", "wait", &tab, "--timeout", "1s"]);
    assert_eq!(waited.status.code(), Some(4), "{}", text(&waited));
    // Then done, with what it said.
    let waited = run(&socket, &["tab", "wait", &tab, "--timeout", "20s"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited));
    assert_eq!(said(&waited), "All done");
    // It got the prompt once and whole, after it had started.
    let screen = said(&run(&socket, &["tab", "capture", &tab, "-a"]));
    assert_eq!(screen.matches("got: ").count(), 1, "{screen}");
    let got = screen
        .lines()
        .find(|line| line.starts_with("got: "))
        .unwrap();
    assert!(got.contains("do the thing"), "{got}");
    let shown = said(&run(&socket, &["tab", "show", &tab]));
    assert!(
        shown.contains("tab %0, number 1") && shown.contains("agent: Slow, done"),
        "{shown}"
    );

    // Two at once: all of them are waited for, and each says its state.
    let one = said(&run(&socket, &["tab", "new", "Slow", "-p", "one"]));
    let two = said(&run(&socket, &["tab", "new", "Slow", "-p", "two"]));
    let waited = run(&socket, &["tab", "wait", &one, &two, "--timeout", "20s"]);
    assert_eq!(waited.status.code(), Some(0), "{}", text(&waited));
    assert_eq!(
        said(&waited),
        format!("{one}\tdone\tAll done\n{two}\tdone\tAll done")
    );

    // A prompt is for an agent, and is not typed to a shell.
    let none = run(&socket, &["tab", "new", "-p", "rm -rf nothing"]);
    assert!(!none.status.success() && text(&none).contains("name one"));

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn a_tab_that_waits_for_you_closes_or_loses_its_agent_is_not_waited_on_for_ever() {
    let socket = socket("ends");
    // One that asks, and one that leaves in the middle of its work.
    let asks = "printf '\\033[?2004h'; read line; $VILU set-state waiting Allow Bash; cat";
    let leaves = "printf '\\033[?2004h'; read line; $VILU set-state working; sleep 2";
    let mut server = server_with_agents(&socket, &[("Asks", asks), ("Leaves", leaves)]);

    // Waiting for you: 2, from wait and from send, and nothing is typed.
    let tab = said(&run(&socket, &["tab", "new", "Asks", "-p", "go"]));
    let waited = run(&socket, &["tab", "wait", &tab, "--timeout", "20s"]);
    assert_eq!(waited.status.code(), Some(2), "{}", text(&waited));
    let sent = run(&socket, &["tab", "send", &tab, "yes"]);
    assert_eq!(sent.status.code(), Some(2), "{}", text(&sent));
    assert!(text(&sent).contains("waits for the user"));
    assert_eq!(tabs(&socket)[0]["state"], "waiting");
    assert!(!said(&run(&socket, &["tab", "capture", &tab])).contains("yes"));

    // Closed while it is waited on: 3.
    let waiting = Command::new(BINARY)
        .args(["tab", "wait", &tab, "--any", "--timeout", "20s"])
        .env("VILU_SOCKET", &socket)
        .env_remove("VILU_TAB")
        .output();
    // It was waiting for you, so that ended at once, with 2; now at work.
    assert_eq!(waiting.unwrap().status.code(), Some(2));
    assert!(
        run_in(&socket, Some(0), &["set-state", "working"])
            .status
            .success()
    );
    let waiting = Command::new(BINARY)
        .args(["tab", "wait", &tab])
        .env("VILU_SOCKET", &socket)
        .env_remove("VILU_TAB")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    sleep(Duration::from_millis(700));
    assert!(run(&socket, &["tab", "close", &tab, "-f"]).status.success());
    let waited = waiting.wait_with_output().unwrap();
    assert_eq!(waited.status.code(), Some(3), "{}", text(&waited));
    assert_eq!(said(&waited), "the tab closed");

    // Its agent gone in the middle of its work: 3, where it stayed at
    // work for ever; and what is sent there after is no agent's work.
    let tab = said(&run(&socket, &["tab", "new", "Leaves", "-p", "go"]));
    let waited = run(&socket, &["tab", "wait", &tab, "--timeout", "20s"]);
    assert_eq!(waited.status.code(), Some(3), "{}", text(&waited));
    assert_eq!(said(&waited), "the agent exited");
    let left = &tabs(&socket)[0];
    assert_eq!(
        (&left["state"], &left["running"]),
        (&"exited".into(), &false.into())
    );
    assert!(
        run(&socket, &["tab", "send", &tab, "echo hello"])
            .status
            .success()
    );
    assert_eq!(tabs(&socket)[0]["state"], "exited");

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn a_tab_keeps_its_id_and_an_agent_s_own_tab_and_grandchildren_are_refused() {
    let socket = socket("ids");
    let mut server = Server::start(&socket, "cat");
    let ids: Vec<String> = (0..3)
        .map(|_| said(&run(&socket, &["tab", "new"])))
        .collect();
    assert_eq!(ids, ["%0", "%1", "%2"]);
    // The first closed, the others are one number down, and who they are.
    assert!(run(&socket, &["tab", "close", "%0"]).status.success());
    let now = tabs(&socket);
    assert_eq!((&now[0]["id"], &now[0]["number"]), (&1.into(), &1.into()));
    let shown = said(&run(&socket, &["tab", "show", "%2", "--json"]));
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!((&shown["id"], &shown["number"]), (&2.into(), &2.into()));
    assert!(text(&run(&socket, &["tab", "show", "%0"])).contains("no tab %0"));

    // What a tab's JSON says, so that a field taken away is noticed.
    let mut keys: Vec<&str> = now[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "agent", "cwd", "editing", "git", "id", "name", "number", "parent", "running", "said",
            "session", "shown", "since", "state", "unseen"
        ]
    );

    // From inside tab %1, which is number 1: its own tab is refused,
    // however it is named.
    for own in ["%1", "1"] {
        for command in [&["send", own, "hi"][..], &["wait", own], &["close", own]] {
            let refused = run_in(&socket, Some(1), &[&["tab"], command].concat());
            assert!(!refused.status.success(), "{command:?}");
            assert!(text(&refused).contains("is your own"), "{}", text(&refused));
        }
    }
    assert!(
        run_in(&socket, Some(1), &["tab", "send", "%2", "hi"])
            .status
            .success()
    );

    // A tab opened from a tab has it as its parent, and opens none itself.
    let child = said(&run_in(&socket, Some(1), &["tab", "new"]));
    assert_eq!(tabs(&socket)[2]["parent"], 1);
    let id: usize = child.trim_start_matches('%').parse().unwrap();
    let grandchild = run_in(&socket, Some(id), &["tab", "new"]);
    assert!(!grandchild.status.success());
    assert!(
        text(&grandchild).contains("opens no tabs"),
        "{}",
        text(&grandchild)
    );
    // And only so many at once.
    for _ in 0..7 {
        assert!(run_in(&socket, Some(1), &["tab", "new"]).status.success());
    }
    let ninth = run_in(&socket, Some(1), &["tab", "new"]);
    assert!(
        text(&ninth).contains("close some first"),
        "{}",
        text(&ninth)
    );

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn a_tab_s_changes_are_read_and_a_tab_is_opened_in_a_worktree() {
    let socket = socket("diff");
    let folder = socket.parent().unwrap().to_path_buf();
    let mut server = Server::start(&socket, "cat");
    let repo = folder.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend_from_slice(args);
        let done = Command::new("git")
            .args(all)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(done.status.success(), "{}", text(&done));
    };
    std::fs::write(repo.join("a.txt"), "hello\n").unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "first"]);
    std::fs::write(repo.join("a.txt"), "hello\nthere\n").unwrap();
    std::fs::write(repo.join("new.txt"), "brand new\n").unwrap();

    let tab = said(&run(&socket, &["tab", "new", repo.to_str().unwrap()]));
    let diff = said(&run(&socket, &["tab", "diff", &tab]));
    assert!(
        diff.contains("+there") && diff.contains("+brand new"),
        "{diff}"
    );
    let stat = said(&run(&socket, &["tab", "diff", &tab, "--stat"]));
    assert!(stat.contains("a.txt") && stat.contains("new.txt"), "{stat}");
    assert!(!stat.contains("+there"), "{stat}");
    // Since a commit, with the option first; and one that is no commit
    // there is said, where the diff was since the main branch after all.
    let since = said(&run(&socket, &["tab", "diff", "--stat", &tab, "HEAD"]));
    assert_eq!(since, stat);
    let nowhere = run(&socket, &["tab", "diff", &tab, "nowhere"]);
    assert_eq!(nowhere.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&nowhere.stderr),
        format!("vilu: no commit nowhere in tab {tab}'s repository\n")
    );
    assert!(nowhere.stdout.is_empty());
    // What `ls --json` says of it, once git has been asked.
    let start = Instant::now();
    while tabs(&socket)[0]["git"]["files"]
        .as_array()
        .is_none_or(|files| files.len() < 2)
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "git was not asked"
        );
        sleep(Duration::from_millis(50));
    }
    assert_eq!(tabs(&socket)[0]["git"]["branch"], "main");
    let shown = said(&run(&socket, &["tab", "show", &tab]));
    assert!(
        shown.contains("branch: main") && shown.contains("? new.txt"),
        "{shown}"
    );

    // In a worktree of its own, beside the repository.
    let opened = run(
        &socket,
        &["tab", "new", repo.to_str().unwrap(), "-w", "topic"],
    );
    let other = said(&opened);
    assert!(opened.status.success(), "{}", text(&opened));
    let shown = said(&run(&socket, &["tab", "show", &other, "--json"]));
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    let there = repo.with_file_name("repo-topic").canonicalize().unwrap();
    assert_eq!(shown["cwd"], there.to_str().unwrap());
    // Outside a repository there is nothing to compare.
    let outside = said(&run(&socket, &["tab", "new", "/"]));
    assert!(text(&run(&socket, &["tab", "diff", &outside])).contains("not in a git repository"));

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn a_tab_is_switched_to_from_outside_and_its_keys_are_not_the_program_s() {
    let socket = socket("switch");
    let mut server = Server::start(&socket, "cat");
    let (tmp, root) = (
        said(&run(&socket, &["tab", "new", "/tmp"])),
        said(&run(&socket, &["tab", "new", "/"])),
    );
    let shown = |socket: &Path| -> Vec<bool> {
        let shown = |tab: &serde_json::Value| tab["shown"].as_bool().unwrap();
        tabs(socket).iter().map(shown).collect()
    };
    // With nobody attached, it is what the next window finds.
    assert!(run(&socket, &["tab", "switch", &tmp]).status.success());
    let mut window = attach(&socket, 80, 16).await;
    frames_until(&mut window, "1 tmp").await;
    assert_eq!(shown(&socket), [true, false]);

    // Switched, the window shows the other tab and says why.
    let switched = run(&socket, &["tab", "switch", &root]);
    assert!(switched.status.success() && switched.stdout.is_empty());
    frames_until(&mut window, "vilu tab switch: tab 2").await;
    assert_eq!(shown(&socket), [false, true]);
    // What is typed now is not the program's: it was typed for another tab.
    type_text(&mut window, "xyzzy").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    sleep(Duration::from_millis(300));
    assert!(!said(&run(&socket, &["tab", "capture", &root])).contains("xyzzy"));
    // `i` types to it, as anywhere in Normal mode.
    type_text(&mut window, "ihello").await;
    frames_until(&mut window, "hello").await;
    assert!(said(&run(&socket, &["tab", "capture", &root])).contains("hello"));

    // To the tab a window already shows, nothing changes: it is still
    // typed to. By its number or its folder's name too.
    assert!(run(&socket, &["tab", "switch", "2"]).status.success());
    type_text(&mut window, " again").await;
    frames_until(&mut window, "again").await;
    assert!(run(&socket, &["tab", "switch", "tmp"]).status.success());
    assert_eq!(shown(&socket), [true, false]);

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn of_two_servers_started_at_once_one_stays() {
    let socket = socket("race");
    let folder = socket.parent().unwrap().to_path_buf();
    use std::os::unix::fs::DirBuilderExt;
    let mut private = std::fs::DirBuilder::new();
    private.recursive(true).mode(0o700).create(&folder).unwrap();
    let start = || {
        Server(
            Command::new(BINARY)
                .arg("__serve")
                .env("VILU_SOCKET", &socket)
                .env("XDG_STATE_HOME", &folder)
                .env("XDG_CONFIG_HOME", &folder)
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let (mut one, mut two) = (start(), start());
    let began = Instant::now();
    let (mut stayed, left) = loop {
        assert!(began.elapsed() < Duration::from_secs(5), "neither left");
        if one.0.try_wait().unwrap().is_some() {
            break (two, one);
        }
        if two.0.try_wait().unwrap().is_some() {
            break (one, two);
        }
        sleep(Duration::from_millis(20));
    };
    drop(left);
    // The one that stayed is the one that answers.
    let ls = text(&run(&socket, &["ls"]));
    assert!(ls.contains(&format!("server {},", stayed.0.id())), "{ls}");
    assert!(run(&socket, &["kill"]).status.success());
    assert!(stayed.exits());
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn the_tabs_open_last_time_reopen_and_are_saved_where_they_got_to() {
    let socket = socket("reopen");
    let folder = socket.parent().unwrap().to_path_buf();
    let here = env!("CARGO_MANIFEST_DIR");
    let state = folder.join("vilu/tabs");
    // Private, as the server wants the socket's folder to be.
    use std::os::unix::fs::DirBuilderExt;
    let mut private = std::fs::DirBuilder::new();
    private.recursive(true).mode(0o700);
    private.create(state.parent().unwrap()).unwrap();
    std::fs::write(&state, format!("1\n/tmp\n{here}\n")).unwrap();
    // A shell, so `cd` moves it.
    let mut server = Server::start(&socket, "exec sh");
    let mut window = attach(&socket, 80, 16).await;
    // Both, with the second shown as it was: its folder is in the sidebar.
    frames_until_all(&mut window, &["1 tmp", "2 vilu", "TERMINAL"]).await;

    type_text(&mut window, "cd /").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    let start = Instant::now();
    // /tmp as the system has it: on macOS, /private/tmp.
    let tmp = std::path::Path::new("/tmp").canonicalize().unwrap();
    let wanted = format!("1\n{}\n/\n", tmp.display());
    while std::fs::read_to_string(&state).unwrap() != wanted {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "not saved where it got to"
        );
        sleep(Duration::from_millis(50));
    }

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(&folder);
}

#[tokio::test]
async fn a_tab_follows_its_shell_to_another_folder() {
    let socket = socket("follow");
    let mut server = Server::start(&socket, "exec sh");
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "1 vilu").await;
    type_text(&mut window, "cd /tmp").await;
    press(&mut window, KeyCode::Enter, KeyModifiers::NONE).await;
    // The current tab's label is now the new folder's name: only what
    // changed in it is sent, after its number.
    let mut seen = String::new();
    while !["48;5;110mtmp ", "48;5;110m 1 tmp "]
        .iter()
        .any(|label| seen.contains(label))
    {
        let message = tokio::time::timeout(Duration::from_secs(5), receive(&mut window)).await;
        let Ok(Ok(Some(ToClient::Frame(bytes)))) = message else {
            panic!("the tab did not follow, having seen {seen:?}");
        };
        seen.push_str(&String::from_utf8_lossy(&bytes));
    }
    let listed = text(&run(&socket, &["ls"]));
    assert!(listed.contains("1 tab(s)"), "{listed}");

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn restart_waits_for_the_agents_then_a_new_server_reopens_the_tabs() {
    let socket = socket("restart");
    let mut server = Server::start(&socket, "echo ready; exec sh");
    let mut window = first_tab(&socket, 80, 16).await;
    frames_until(&mut window, "ready").await;

    // A server of this version says so, as a client asks before attaching.
    let mut asking = UnixStream::connect(&socket).await.unwrap();
    send(&mut asking, &ToServer::Version).await.unwrap();
    let answer = receive::<ToClient>(&mut asking).await.unwrap();
    assert_eq!(
        answer,
        Some(ToClient::Text(env!("CARGO_PKG_VERSION").into()))
    );

    // While the tab's agent works, restart waits for it.
    assert!(
        run_in(&socket, Some(0), &["set-state", "working"])
            .status
            .success()
    );
    let restart = Command::new(BINARY)
        .arg("restart")
        .env("VILU_SOCKET", &socket)
        .env_remove("VILU_TAB")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    sleep(Duration::from_millis(1500));
    assert!(server.0.try_wait().unwrap().is_none(), "it did not wait");
    assert!(
        run_in(&socket, Some(0), &["set-state", "done"])
            .status
            .success()
    );
    let restart = restart.wait_with_output().unwrap();
    let said = text(&restart);
    assert!(restart.status.success(), "{said}");
    assert!(said.contains("waiting for 1 "), "{said}");

    // The window hears why, to attach again; the old server goes, and the
    // new one has the tab back.
    let last = last_message(&mut window).await;
    assert_eq!(last, Some(ToClient::Bye("restarting".into())));
    assert!(server.exits(), "the old server did not stop");
    let start = Instant::now();
    while !text(&run(&socket, &["ls"])).contains("1 tab(s)") {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{}",
            text(&run(&socket, &["ls"]))
        );
        sleep(Duration::from_millis(50));
    }
    let ls = text(&run(&socket, &["ls"]));
    assert!(!ls.contains(&format!("server {},", server.0.id())), "{ls}");

    // --now does not wait.
    assert!(
        run_in(&socket, Some(0), &["set-state", "working"])
            .status
            .success()
    );
    assert!(run(&socket, &["restart", "--now"]).status.success());
    assert!(
        run(&socket, &["kill"]).status.success() || {
            sleep(Duration::from_millis(500));
            run(&socket, &["kill"]).status.success()
        }
    );
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

/// What a command said on stderr, alone.
fn error(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// As `run`, with `piped` on its stdin.
fn run_with(socket: &Path, args: &[&str], piped: &str) -> Output {
    use std::io::Write;
    let mut child = Command::new(BINARY)
        .args(args)
        .env("VILU_SOCKET", socket)
        .env_remove("VILU_TAB")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(piped.as_bytes()).unwrap();
    drop(stdin);
    child.wait_with_output().unwrap()
}

/// Every command, what it needs at the least, and how it says it is
/// called.
const COMMANDS: [(&[&str], &[&str], &str); 14] = [
    (&["ls"], &[], "vilu ls [--json]"),
    (&["kill"], &[], "vilu kill"),
    (&["restart"], &[], "vilu restart [--now]"),
    (
        &["tab", "new"],
        &[],
        "vilu tab new [Agent] [dir] [-w branch] [-p prompt]",
    ),
    (&["tab", "send"], &["1"], "vilu tab send <tab> [text]"),
    (
        &["tab", "wait"],
        &["1"],
        "vilu tab wait <tab>... [--any] [--timeout 9m]",
    ),
    (&["tab", "show"], &["1"], "vilu tab show <tab> [--json]"),
    (
        &["tab", "diff"],
        &["1"],
        "vilu tab diff <tab> [rev] [--stat]",
    ),
    (&["tab", "capture"], &["1"], "vilu tab capture <tab> [-a]"),
    (&["tab", "switch"], &["1"], "vilu tab switch <tab>"),
    (&["tab", "close"], &["1"], "vilu tab close <tab> [-f]"),
    (&["tab", "list"], &[], "vilu tab list [--json]"),
    (
        &["hooks"],
        &["install", "claude"],
        "vilu hooks install|uninstall claude|codex|opencode",
    ),
    (&["skill"], &["show"], "vilu skill install|uninstall|show"),
];

#[test]
fn every_command_refuses_what_it_does_not_take_and_says_how_it_is_called() {
    // No server is asked: what is wrong is said before.
    let socket = socket("usage");
    let refused = |args: &[&str], said: String| {
        let output = run(&socket, args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(error(&output), format!("vilu: {said}\n"), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    };
    for (name, needs, usage) in COMMANDS {
        // An option it does not know, before the rest and after it. For
        // `tab send`, what follows the tab is text, and is not looked at.
        let before = [name, &["-x"], needs].concat();
        refused(&before, format!("unknown option -x; usage: {usage}"));
        let sends = name.ends_with(&["send"]);
        if !sends {
            let after = [name, needs, &["--nope"]].concat();
            refused(&after, format!("unknown option --nope; usage: {usage}"));
        }
        // A word too many, where the words are counted.
        let counted = !["send", "wait", "new", "diff"].contains(name.last().unwrap());
        if counted {
            let extra = [name, needs, &["more"]].concat();
            refused(&extra, format!("unexpected argument more; usage: {usage}"));
        }
        // Too few, for those that need one.
        if !needs.is_empty() {
            refused(name, format!("missing argument; usage: {usage}"));
        }
    }
    refused(
        &["tab", "diff", "1", "HEAD", "more"],
        "unexpected argument more; usage: vilu tab diff <tab> [rev] [--stat]".into(),
    );
    refused(
        &["tab", "new", "Claude", "/tmp", "more"],
        "unexpected argument more; usage: vilu tab new [Agent] [dir] [-w branch] [-p prompt]"
            .into(),
    );
    // What an option takes, when it is not there.
    for (args, takes) in [
        (
            &["tab", "wait", "1", "--timeout"][..],
            "--timeout takes a time, as 9m",
        ),
        (
            &["tab", "new", "-p"],
            "-p takes a prompt, or - to read it from stdin",
        ),
        (
            &["tab", "new", "--prompt"],
            "--prompt takes a prompt, or - to read it from stdin",
        ),
        (&["tab", "new", "-w"], "-w takes a branch's name"),
    ] {
        let usage = COMMANDS
            .iter()
            .find(|(name, ..)| **name == args[..2])
            .unwrap()
            .2;
        refused(args, format!("{takes}; usage: {usage}"));
    }
    refused(
        &["tab", "wait", "1", "--timeout", "soon"],
        "not a time: soon; as 30s, 9m or 2h".into(),
    );
    // An agent after its folder is not taken for a second folder.
    refused(
        &["tab", "new", "/tmp", "Claude"],
        "unexpected argument Claude; usage: vilu tab new [Agent] [dir] [-w branch] [-p prompt]"
            .into(),
    );
    // A command that is none, of vilu's or of one of its commands.
    let tabs = "vilu tab new|send|wait|show|diff|capture|switch|close|list";
    refused(&["tab"], format!("missing argument; usage: {tabs}"));
    refused(
        &["tab", "open"],
        format!("unknown command: tab open; usage: {tabs}"),
    );
    refused(
        &["skill", "list"],
        "unknown command: skill list; usage: vilu skill install|uninstall|show".into(),
    );
    refused(
        &["hooks", "install", "gemini"],
        "unknown command: hooks install gemini; \
         usage: vilu hooks install|uninstall claude|codex|opencode"
            .into(),
    );
    refused(
        &["open"],
        "unknown command: open; vilu --help lists them".into(),
    );
    // And vilu --help says each as the command itself does, but for the
    // agents, which it names under it.
    let help = said(&run(&socket, &["--help"]));
    for (.., usage) in COMMANDS {
        for word in usage.split_whitespace().filter(|word| !word.contains('|')) {
            assert!(help.contains(word), "{usage}: {word}");
        }
    }
}

#[test]
fn options_go_before_or_after_a_tab_which_every_command_names_the_same_way() {
    let socket = socket("shape");
    let mut server = Server::start(&socket, "cat");
    // Two tabs in one folder, which has both their names, and one apart.
    let folder = socket.parent().unwrap().join("twice");
    std::fs::create_dir_all(&folder).unwrap();
    let twice = folder.to_str().unwrap();
    assert_eq!(said(&run(&socket, &["tab", "new", twice])), "%0");
    assert_eq!(said(&run(&socket, &["tab", "new", "--", twice])), "%1");
    assert_eq!(said(&run(&socket, &["tab", "new", "/"])), "%2");
    // Their agents have said what they do, as a hook does.
    for tab in 0..3 {
        let done = run_in(&socket, Some(tab), &["set-state", "done", "Ready"]);
        assert!(done.status.success());
    }

    // Each option, before the tab and after it, says the same.
    for (before, after) in [
        (&["ls", "--json"][..], &["tab", "list", "--json"][..]),
        (
            &["tab", "show", "--json", "%2"],
            &["tab", "show", "%2", "--json"],
        ),
        (
            &["tab", "capture", "-a", "3"],
            &["tab", "capture", "3", "--all"],
        ),
        (
            &["tab", "wait", "--any", "--timeout", "5s", "%0", "3"],
            &["tab", "wait", "%0", "--timeout", "5s", "3", "--any"],
        ),
    ] {
        let (before, after) = (run(&socket, before), run(&socket, after));
        assert!(before.status.success(), "{}", text(&before));
        // But for how long each has been done.
        let since = |output: &Output| {
            let said = said(output);
            let end = said.find("\"since\":").unwrap_or(said.len());
            said[..end].to_string()
        };
        assert_eq!(since(&before), since(&after));
    }
    assert_eq!(
        said(&run(&socket, &["tab", "wait", "%0", "3"])),
        "%0\tdone\tReady\n3\tdone\tReady"
    );
    assert_eq!(said(&run(&socket, &["tab", "wait", "%2"])), "Ready");

    // A tab that is not there, or that two are, by every command that
    // takes one: the same words, on stderr, and 1.
    let commands = ["send", "wait", "show", "diff", "capture", "switch", "close"];
    for command in commands {
        for (name, wrong) in [
            ("%9", "no tab %9".to_string()),
            ("9", "no tab 9".to_string()),
            ("0", "no tab 0".to_string()),
            ("nowhere", "no tab nowhere".to_string()),
            (
                "twice",
                "more than one tab is twice; give its number".to_string(),
            ),
        ] {
            let args = match command {
                "send" => vec!["tab", command, name, "hello"],
                _ => vec!["tab", command, name],
            };
            let output = run(&socket, &args);
            assert_eq!(output.status.code(), Some(1), "{args:?}");
            assert_eq!(error(&output), format!("vilu: {wrong}\n"), "{args:?}");
            assert!(output.stdout.is_empty(), "{args:?}");
        }
    }
    assert_eq!(tabs(&socket).len(), 3);

    // What follows the tab in `tab send` is text, dashes and all; with
    // none, or `-`, it is read from stdin; and an empty pipe is nothing.
    let dashed = ["tab", "send", "--", "%2", "--force", "-x", "--", "y"];
    for (args, piped) in [
        (&dashed[..], None),
        (&["tab", "send", "%2"], Some("piped in\n")),
        (&["tab", "send", "%2", "-"], Some("by a dash\n")),
    ] {
        let sent = match piped {
            Some(piped) => run_with(&socket, args, piped),
            None => run(&socket, args),
        };
        assert!(sent.status.success(), "{}", text(&sent));
        // Its agent is at work on that, and says it is done.
        let done = run_in(&socket, Some(2), &["set-state", "done"]);
        assert!(done.status.success());
    }
    for nothing in [&["tab", "send", "%2"][..], &["tab", "send", "%2", "-"]] {
        let output = run(&socket, nothing);
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(
            error(&output),
            "vilu: nothing to send: give it, or pipe it in\n"
        );
    }
    let prompt = run(&socket, &["tab", "new", "Claude", "-p", "-"]);
    assert_eq!(
        error(&prompt),
        "vilu: nothing to read the prompt from: pipe it in\n"
    );
    let start = Instant::now();
    let screen = loop {
        let screen = said(&run(&socket, &["tab", "capture", "%2"]));
        if screen.contains("by a dash") {
            break screen;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{screen}");
        sleep(Duration::from_millis(50));
    };
    assert!(
        screen.contains("--force -x -- y") && screen.contains("piped in"),
        "{screen}"
    );

    // Closed with the option first; and a word after `kill` stops nothing.
    assert!(run(&socket, &["tab", "close", "-f", "%2"]).status.success());
    assert!(
        run(&socket, &["tab", "close", "%1", "--force"])
            .status
            .success()
    );
    assert_eq!(tabs(&socket).len(), 1);
    assert!(!run(&socket, &["kill", "now"]).status.success());
    assert!(run(&socket, &["ls"]).status.success());

    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[test]
fn a_server_older_than_a_command_is_said_to_be_by_each_one_the_same_way() {
    use std::os::unix::fs::DirBuilderExt;
    let socket = socket("older");
    let folder = socket.parent().unwrap().to_path_buf();
    let mut private = std::fs::DirBuilder::new();
    private.recursive(true).mode(0o700).create(&folder).unwrap();
    // A server as 0.7.6 was: it does not know `Tabs` or `TabOpen`, and
    // closes the socket on them; `%7` is to it a folder's name.
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            while let Ok((mut stream, _)) = listener.accept().await {
                let answer = match receive::<ToServer>(&mut stream).await {
                    Ok(Some(
                        ToServer::Tabs | ToServer::TabOpen { .. } | ToServer::TabSwitch { .. },
                    )) => continue,
                    Ok(Some(
                        ToServer::TabSend { tab, .. }
                        | ToServer::TabState { tab }
                        | ToServer::TabCapture { tab, .. }
                        | ToServer::TabClose { tab, .. },
                    )) => ToClient::Error(format!("no tab {tab}")),
                    Ok(Some(ToServer::TabNew { .. })) => ToClient::Text("1".into()),
                    _ => ToClient::Text("an old server".into()),
                };
                let _ = send(&mut stream, &answer).await;
            }
        });
    });

    let older = "vilu: the server running is older than this vilu: \
                 vilu restart brings this one in\n";
    for command in [
        &["ls", "--json"][..],
        &["tab", "list", "--json"],
        &["tab", "show", "1"],
        &["tab", "diff", "1"],
        &["tab", "new", "Claude", "-p", "a prompt"],
        &["tab", "send", "%7", "hello"],
        &["tab", "wait", "%7"],
        &["tab", "capture", "%7"],
        &["tab", "switch", "%7"],
        &["tab", "switch", "1"],
        &["tab", "close", "%7"],
    ] {
        let output = run(&socket, command);
        assert_eq!(output.status.code(), Some(1), "{command:?}");
        assert_eq!(error(&output), older, "{command:?}");
        assert!(output.stdout.is_empty(), "{command:?}");
    }
    // What it does know is still asked of it, as 0.7.6 asked.
    assert_eq!(said(&run(&socket, &["ls"])), "an old server");
    assert_eq!(said(&run(&socket, &["tab", "new"])), "1");
    assert_eq!(
        error(&run(&socket, &["tab", "capture", "7"])),
        "vilu: no tab 7\n"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

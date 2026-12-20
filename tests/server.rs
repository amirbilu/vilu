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

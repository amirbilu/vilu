//! The server and its commands, driven through the binary and its socket.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Output},
    thread::sleep,
    time::{Duration, Instant},
};

use tokio::net::UnixStream;
use vilu2::server::{ToClient, ToServer, receive, send};

const BINARY: &str = env!("CARGO_BIN_EXE_vilu2");

/// A socket of the test's own, so a server someone is using is left alone.
fn socket(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vilu2-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir.join("socket")
}

fn run(socket: &Path, args: &[&str]) -> Output {
    Command::new(BINARY)
        .args(args)
        .env("VILU2_SOCKET", socket)
        .output()
        .unwrap()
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
    fn start(socket: &Path) -> Server {
        let child = Command::new(BINARY)
            .arg("__serve")
            .env("VILU2_SOCKET", socket)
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

/// A window attached at this size.
async fn attach(socket: &Path, cols: u16, rows: u16) -> UnixStream {
    let mut window = UnixStream::connect(socket).await.unwrap();
    send(&mut window, &ToServer::Attach { cols, rows })
        .await
        .unwrap();
    window
}

/// Read frames until what has arrived holds `wanted`.
async fn frames_until(window: &mut UnixStream, wanted: &str) {
    let mut seen = String::new();
    while !seen.contains(wanted) {
        let message = tokio::time::timeout(Duration::from_secs(5), receive(window)).await;
        match message.expect("no frame in time").unwrap() {
            Some(ToClient::Frame(bytes)) => seen.push_str(&String::from_utf8_lossy(&bytes)),
            other => panic!("expected a frame, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_window_attaches_hears_reports_and_is_told_when_the_server_stops() {
    let socket = socket("attach");
    assert!(text(&run(&socket, &["ls"])).contains("no server running"));
    assert!(text(&run(&socket, &["kill"])).contains("no server running"));
    // A hook with no server to tell is not an error.
    assert!(
        run(&socket, &["report", "--state", "idle"])
            .status
            .success()
    );

    let mut server = Server::start(&socket);
    assert!(text(&run(&socket, &["ls"])).contains("0 window(s) attached"));

    let mut window = attach(&socket, 70, 16).await;
    frames_until(&mut window, "vilu2").await;
    assert!(text(&run(&socket, &["ls"])).contains("1 window(s) attached"));

    assert!(
        run(&socket, &["report", "--state", "working"])
            .status
            .success()
    );
    frames_until(&mut window, "--state working").await;

    // A second server finds the first and leaves.
    assert!(text(&run(&socket, &["__serve"])).contains("already running"));

    assert!(run(&socket, &["kill"]).status.success());
    let mut last = None;
    while let Ok(Some(message)) = receive::<ToClient>(&mut window).await {
        last = Some(message);
    }
    assert_eq!(last, Some(ToClient::Bye("the server stopped".into())));
    assert!(server.exits(), "the server did not stop");
    assert!(!socket.exists());
    assert!(text(&run(&socket, &["ls"])).contains("no server running"));
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

#[tokio::test]
async fn a_window_that_resizes_is_drawn_again_at_its_new_size() {
    let socket = socket("resize");
    let mut server = Server::start(&socket);
    let mut window = attach(&socket, 70, 16).await;
    frames_until(&mut window, "70×16").await;
    let resize = crossterm::event::Event::Resize(90, 20);
    send(&mut window, &ToServer::Event(resize)).await.unwrap();
    frames_until(&mut window, "90×20").await;
    assert!(run(&socket, &["kill"]).status.success());
    assert!(server.exits());
    let _ = std::fs::remove_dir_all(socket.parent().unwrap());
}

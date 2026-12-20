//! The app as a background process, and the clients that attach to it.
//!
//! The server owns everything: the sessions and their terminals, the tree,
//! the changes, what the agents report. A client is a terminal showing
//! vilu: it sends the person's keys and its size, and prints the frames the
//! server draws for it.
//!
//! On the socket each message is its length, then the message itself.

pub mod client;
pub mod serve;

use std::{
    env, fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

use crossterm::event::Event;

use crate::{app::State, state::Session};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// This vilu's version, which a client compares with its server's.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Why a server says goodbye on `vilu restart`: an attached client hearing
/// it waits for the next server and attaches to it.
pub const RESTARTING: &str = "restarting";

/// What a client says to the server.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum ToServer {
    /// A client attaching, at its size.
    Attach { cols: u16, rows: u16 },
    /// A key, a click, a paste or a new size in an attached client.
    Event(Event),
    /// `vilu ls`: answered with [`ToClient::Text`].
    List,
    /// `vilu kill`.
    Kill,
    /// `vilu set-state`, from an agent's hooks: what the agent in tab
    /// `tab` is doing.
    /// What it said with it, such as why it waits.
    SetState {
        tab: usize,
        state: State,
        said: Option<String>,
    },
    /// `vilu hook`: the session of the agent in tab `tab`, to resume after
    /// a restart. Last, so the messages before keep their numbers.
    Session { tab: usize, session: Session },
    /// `vilu hook`: the folder the agent in tab `tab` works in, and the
    /// file it is editing, as absolute paths.
    Doing {
        tab: usize,
        cwd: Option<PathBuf>,
        editing: Option<PathBuf>,
    },
    /// `vilu tab send`: type `text` to a tab, by its id as `%7`, its number
    /// or its folder, and press Enter. Answered with [`ToClient::Text`] or [`ToClient::Error`].
    TabSend { tab: String, text: String },
    /// `vilu tab wait`: what a tab's agent is doing, and what it said, as
    /// [`ToClient::Text`]: the state, a tab, and the words.
    TabState { tab: String },
    /// `vilu tab new`: a tab in `dir`, starting the agent named, if one is.
    /// Answered with its number.
    TabNew { agent: String, dir: PathBuf },
    /// `vilu tab close`: as `:q`, or as `:q!` with `force`.
    TabClose { tab: String, force: bool },
    /// `vilu tab capture`: the text on a tab's screen, and with `history`
    /// what scrolled off it, as [`ToClient::Text`].
    TabCapture { tab: String, history: bool },
    /// The server's version, as [`ToClient::Text`]. A server older than
    /// this message closes the socket instead.
    Version,
    /// `vilu restart`: stop, and start `exe`, the client's own binary, in
    /// its place, which opens the tabs again and resumes their agents.
    /// Unless `now`, while an agent works it is refused with
    /// [`ToClient::Error`] naming the tabs, to be asked again.
    Restart { now: bool, exe: PathBuf },
    /// `vilu ls --json`: every tab, as JSON in [`ToClient::Text`], so that
    /// what is said of a tab can grow. This and what follows are last, so
    /// the messages before keep their numbers; a server older than one of
    /// them closes the socket instead of answering.
    Tabs,
    /// `vilu tab new`, with what [`ToServer::TabNew`] cannot say: a first
    /// `prompt` for the agent, kept until it can take one, and the tab the
    /// command was run in, as `parent`. Answered with the tab's id, `%7`.
    TabOpen {
        agent: String,
        dir: PathBuf,
        prompt: Option<String>,
        parent: Option<usize>,
    },
    /// `vilu tab switch`: show a tab, by its id, number or folder, in
    /// every attached client.
    TabSwitch { tab: String },
}

/// What the server says to a client.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub enum ToClient {
    /// Bytes for the client's terminal: what changed since the last frame.
    /// Serde takes a `Vec<u8>` as a list unless told otherwise.
    Frame(#[serde(with = "bytes")] Vec<u8>),
    /// The answer to [`ToServer::List`].
    Text(String),
    /// Leave, and why: the client was detached, or the server stopped.
    Bye(String),
    /// What could not be done, for a command such as `vilu tab send`.
    Error(String),
}

/// A frame's bytes as one block, and not one byte at a time. On the socket
/// they are the same: their count, then the bytes.
mod bytes {
    use std::fmt;

    use serde::{Deserializer, Serializer, de};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        d.deserialize_byte_buf(Bytes)
    }

    struct Bytes;

    impl de::Visitor<'_> for Bytes {
        type Value = Vec<u8>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("bytes")
        }

        fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Vec<u8>, E> {
            Ok(v.to_vec())
        }

        fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Vec<u8>, E> {
            Ok(v)
        }
    }
}

/// Larger than any frame of any client, and small enough to refuse garbage.
const LONGEST: usize = 64 << 20;

/// Where the server listens: one socket per user, in a folder only they can
/// open. `VILU_SOCKET` names another, for tests.
///
/// In the temporary folder, as tmux's is, and not under `XDG_RUNTIME_DIR`:
/// that is removed when the user's last login ends, and with it the way
/// back to agents still running.
pub fn socket() -> PathBuf {
    if let Some(path) = env::var_os("VILU_SOCKET") {
        return path.into();
    }
    let uid = rustix::process::getuid().as_raw();
    env::temp_dir().join(format!("vilu-{uid}")).join("socket")
}

/// Make the folder `socket` is in, readable by its owner only. One there
/// already is used only if it is the user's own and closed to others: in a
/// shared folder, someone else may have made it first.
pub fn make_folder(socket: &Path) -> io::Result<()> {
    let Some(dir) = socket.parent() else {
        return Ok(());
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let meta = fs::symlink_metadata(dir)?;
    let own = meta.uid() == rustix::process::getuid().as_raw();
    if !meta.is_dir() || !own || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a folder only you can open", dir.display()),
        ));
    }
    Ok(())
}

/// A message as it goes on the socket. One longer than [`receive`] takes is
/// refused here, where it is made.
pub fn encode(message: &impl Serialize) -> io::Result<Vec<u8>> {
    let body = postcard::to_stdvec(message).map_err(io::Error::other)?;
    if body.len() > LONGEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "message too long",
        ));
    }
    let length = u32::try_from(body.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut bytes = length.to_be_bytes().to_vec();
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

pub async fn send(to: &mut (impl AsyncWrite + Unpin), message: &impl Serialize) -> io::Result<()> {
    to.write_all(&encode(message)?).await?;
    to.flush().await
}

/// The next message, or `None` once the other side has closed the socket
/// between messages. Closed partway through one is an error.
pub async fn receive<T: DeserializeOwned>(
    from: &mut (impl AsyncRead + Unpin),
) -> io::Result<Option<T>> {
    let mut length = [0; 4];
    // The first byte alone, as only an end before it is a clean close.
    if from.read(&mut length[..1]).await? == 0 {
        return Ok(None);
    }
    from.read_exact(&mut length[1..]).await?;
    let length = usize::try_from(u32::from_be_bytes(length)).unwrap_or(usize::MAX);
    if length > LONGEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).await?;
    postcard::from_bytes(&body)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[tokio::test]
    async fn messages_arrive_as_they_were_sent() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let key = Event::Key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL));
        send(&mut a, &ToServer::Event(key.clone())).await.unwrap();
        send(&mut a, &ToClient::Frame(b"\x1b[Hhello".to_vec()))
            .await
            .unwrap();
        drop(a);
        assert_eq!(receive(&mut b).await.unwrap(), Some(ToServer::Event(key)));
        let frame = ToClient::Frame(b"\x1b[Hhello".to_vec());
        assert_eq!(receive(&mut b).await.unwrap(), Some(frame));
        assert_eq!(receive::<ToClient>(&mut b).await.unwrap(), None);
    }

    #[test]
    fn a_frame_is_written_as_a_list_of_its_bytes_was() {
        // As a list, so clients and servers from before still understand it.
        #[derive(Serialize)]
        enum Before {
            Frame(Vec<u8>),
        }
        let bytes = b"\x1b[Hhello".to_vec();
        assert_eq!(
            encode(&ToClient::Frame(bytes.clone())).unwrap(),
            encode(&Before::Frame(bytes)).unwrap()
        );
    }

    #[tokio::test]
    async fn a_message_cut_short_is_an_error_and_not_a_close() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0]).await.unwrap();
        drop(a);
        assert!(receive::<ToServer>(&mut b).await.is_err());
    }

    #[test]
    fn a_message_too_long_to_be_received_is_not_sent() {
        let frame = ToClient::Frame(vec![0; LONGEST + 1]);
        assert_eq!(
            encode(&frame).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn a_socket_folder_others_can_open_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let dir = env::temp_dir().join(format!("vilu-open-{}", std::process::id()));
        let socket = dir.join("socket");
        make_folder(&socket).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            make_folder(&socket).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        fs::remove_dir(&dir).unwrap();
    }

    #[tokio::test]
    async fn garbage_is_refused() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0, 0, 1, 0xff]).await.unwrap();
        assert!(receive::<ToServer>(&mut b).await.is_err());
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(receive::<ToServer>(&mut b).await.is_err());
    }
}

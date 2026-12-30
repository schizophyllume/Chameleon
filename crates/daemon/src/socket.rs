//! How clients reach the daemon: a Unix socket on Linux and Mac, a named pipe on Windows.
//! Both only work for the user who started it.

use crate::wire::{Open, Status};
use chameleon_core::profile::Home;
use serde::{Serialize, de::DeserializeOwned};
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::io::{ReadHalf, WriteHalf};

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

/// One end of a connection.
pub struct Connection {
    pub reader: BufReader<ReadHalf<Box<dyn Stream>>>,
    pub writer: WriteHalf<Box<dyn Stream>>,
    /// What `next` has read of a line so far.
    partial: Vec<u8>,
}

impl Connection {
    pub(crate) fn new(stream: Box<dyn Stream>) -> Connection {
        let (reader, writer) = tokio::io::split(stream);
        Connection { reader: BufReader::new(reader), writer, partial: vec![] }
    }

    pub async fn send(&mut self, message: &impl Serialize) -> io::Result<()> {
        self.writer.write_all(format!("{}\n", serde_json::to_string(message)?).as_bytes()).await?;
        self.writer.flush().await
    }

    /// The next message, or None at the end. Dropping the future early loses nothing.
    pub async fn next<T: DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        self.reader.read_until(b'\n', &mut self.partial).await?;
        let line = std::mem::take(&mut self.partial);
        if !line.ends_with(b"\n") {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&line)?))
    }
}

/// Connects to the daemon. The error is `NotFound` or `ConnectionRefused` if it isn't running.
pub async fn connect(home: &Home, open: &Open) -> io::Result<Connection> {
    let mut connection = Connection::new(Box::new(platform::connect(home).await?));
    connection.send(open).await?;
    Ok(connection)
}

/// Asks the daemon one thing.
pub async fn ask<T: DeserializeOwned>(home: &Home, open: &Open) -> io::Result<T> {
    let answer = connect(home, open).await?.next().await?;
    answer.ok_or_else(|| io::Error::other("Chameleon stopped"))
}

/// How everyone's doing. None if the daemon isn't running.
pub async fn status(home: &Home) -> io::Result<Option<Status>> {
    use io::ErrorKind::{BrokenPipe, ConnectionRefused, ConnectionReset, NotFound};
    let ask = async || connect(home, &Open::Status).await?.next().await;
    match ask().await {
        // The last two are from a daemon that was stopping when it was asked.
        Err(error)
            if matches!(
                error.kind(),
                NotFound | ConnectionRefused | ConnectionReset | BrokenPipe
            ) =>
        {
            Ok(None)
        }
        result => result,
    }
}

pub(crate) use platform::Listener;

#[cfg(unix)]
mod platform {
    use super::*;
    use std::path::PathBuf;
    use tokio::net::{UnixListener, UnixStream};

    fn path(home: &Home) -> PathBuf {
        home.run().join("daemon.sock")
    }

    pub async fn connect(home: &Home) -> io::Result<UnixStream> {
        UnixStream::connect(path(home)).await
    }

    pub struct Listener(UnixListener);

    impl Listener {
        /// Only call this while holding the daemon's lock: it replaces an old socket.
        pub fn bind(home: &Home) -> io::Result<Listener> {
            let path = path(home);
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            Ok(Listener(UnixListener::bind(path)?))
        }

        pub async fn accept(&mut self) -> io::Result<Connection> {
            Ok(Connection::new(Box::new(self.0.accept().await?.0)))
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::time::Duration;
    use tokio::net::windows::named_pipe::{
        ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
    };

    /// Windows' "all pipe instances are busy".
    const BUSY: i32 = 231;

    /// Pipes share one namespace, so each home folder gets its own name.
    fn name(home: &Home) -> String {
        let mut hasher = DefaultHasher::new();
        home.path().hash(&mut hasher);
        format!(r"\\.\pipe\chameleon-{:016x}", hasher.finish())
    }

    pub async fn connect(home: &Home) -> io::Result<NamedPipeClient> {
        for _ in 0..50 {
            match ClientOptions::new().open(name(home)) {
                Err(error) if error.raw_os_error() == Some(BUSY) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
        Err(io::Error::new(io::ErrorKind::TimedOut, "Chameleon is too busy to answer"))
    }

    pub struct Listener {
        name: String,
        waiting: NamedPipeServer,
    }

    impl Listener {
        pub fn bind(home: &Home) -> io::Result<Listener> {
            let name = name(home);
            let waiting = ServerOptions::new().first_pipe_instance(true).create(&name)?;
            Ok(Listener { name, waiting })
        }

        pub async fn accept(&mut self) -> io::Result<Connection> {
            self.waiting.connect().await?;
            // The next one has to exist before this one is handed over.
            let next = ServerOptions::new().create(&self.name)?;
            Ok(Connection::new(Box::new(std::mem::replace(&mut self.waiting, next))))
        }
    }
}

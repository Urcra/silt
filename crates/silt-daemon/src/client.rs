use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

use crate::protocol::{BusEvent, BusSubscription, Request, Response};

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("could not reach the Silt daemon")]
    Connect(#[source] io::Error),
    #[error("the Silt daemon took too long to answer; it may still finish the request")]
    TimedOut,
    #[error("lost the connection to the Silt daemon")]
    Io(#[source] io::Error),
    #[error("the Silt daemon refused: {0}")]
    Refused(String),
    #[error("the Silt daemon sent an invalid response")]
    Decode(#[from] serde_json::Error),
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Io(error),
        }
    }
}

/// Sends one request and waits for its response, at most `timeout`: none
/// for a request whose work must not be abandoned half way, since the
/// daemon carries it out whether or not anyone waits.
pub fn send(socket: &Path, request: &Request, timeout: Option<Duration>) -> Result<Response, ClientError> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    let response = exchange(socket, line, timeout)?;
    Ok(serde_json::from_str(&response)?)
}

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(windows)]
type Stream = std::fs::File;

#[cfg(unix)]
fn connect(socket: &Path) -> Result<Stream, ClientError> {
    // Someone else's socket in a shared directory would be an impostor.
    if socket.exists() && !silt_os::owned_by_me(socket) {
        return Err(ClientError::Connect(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to another user", socket.display()),
        )));
    }
    Stream::connect(socket).map_err(ClientError::Connect)
}

#[cfg(windows)]
fn connect(socket: &Path) -> Result<Stream, ClientError> {
    silt_os::pipe::connect(socket).map_err(ClientError::Connect)
}

#[cfg(unix)]
fn exchange(socket: &Path, line: Vec<u8>, timeout: Option<Duration>) -> Result<String, ClientError> {
    let mut stream = connect(socket)?;
    stream.set_read_timeout(timeout)?;
    stream.write_all(&line)?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    Ok(response)
}

/// A pipe has no read timeout, so the answer is waited for on a thread of
/// its own, left behind if it takes too long.
#[cfg(windows)]
fn exchange(socket: &Path, line: Vec<u8>, timeout: Option<Duration>) -> Result<String, ClientError> {
    let mut pipe = connect(socket)?;
    let (sender, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let exchanged = pipe.write_all(&line).and_then(|()| {
            let mut response = String::new();
            BufReader::new(pipe).read_line(&mut response).map(|_| response)
        });
        let _ = sender.send(exchanged);
    });
    let answered = match timeout {
        Some(timeout) => answer.recv_timeout(timeout).map_err(|_| ClientError::TimedOut)?,
        None => answer.recv().map_err(|_| ClientError::TimedOut)?,
    };
    Ok(answered?)
}

#[cfg(unix)]
async fn connect_events(socket: &Path) -> Result<tokio::net::UnixStream, ClientError> {
    if socket.exists() && !silt_os::owned_by_me(socket) {
        return Err(ClientError::Connect(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} belongs to another user", socket.display()),
        )));
    }
    tokio::net::UnixStream::connect(socket).await.map_err(ClientError::Connect)
}

#[cfg(windows)]
async fn connect_events(socket: &Path) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, ClientError> {
    silt_os::pipe::connect_async(socket).map_err(ClientError::Connect)
}

type Outgoing = (Vec<u8>, mpsc::Sender<Result<(), ClientError>>);

/// The bus's events on a connection of their own (ADR 0171).
pub struct Events {
    incoming: mpsc::Receiver<Result<Option<BusEvent>, ClientError>>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}

/// Changes which topics an [`Events`] connection hears, from another thread
/// than the one reading it.
pub struct Topics {
    outgoing: tokio::sync::mpsc::UnboundedSender<Outgoing>,
}

/// Listens to the bus's events on `topics`: `threads`, `thread:<id>`, and
/// the rest `BusEvent::topic` names.
///
/// Runs the socket on an async I/O thread so reads and topic changes overlap;
/// a synchronous Windows named pipe serialises them and deadlocks.
pub fn events(socket: &Path, topics: Vec<String>) -> Result<(Events, Topics), ClientError> {
    let mut line = serde_json::to_vec(&Request::Events { topics })?;
    line.push(b'\n');
    let socket = socket.to_path_buf();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (incoming_tx, incoming_rx) = mpsc::channel();
    let (outgoing_tx, mut outgoing_rx) = tokio::sync::mpsc::unbounded_channel::<Outgoing>();
    let (cancel_tx, mut cancel_rx) = tokio::sync::oneshot::channel::<()>();
    std::thread::Builder::new()
        .name("silt-events".into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_io().build() {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready_tx.send(Err(ClientError::Io(error)));
                    return;
                }
            };
            runtime.block_on(async move {
                let stream = match connect_events(&socket).await {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let (read, mut write) = tokio::io::split(stream);
                let mut lines = tokio::io::BufReader::new(read);
                if let Err(error) = async {
                    write.write_all(&line).await?;
                    write.flush().await
                }
                .await
                {
                    let _ = ready_tx.send(Err(ClientError::from(error)));
                    return;
                }
                let mut answer = String::new();
                if let Err(error) = lines.read_line(&mut answer).await {
                    let _ = ready_tx.send(Err(ClientError::from(error)));
                    return;
                }
                match serde_json::from_str::<Response>(&answer) {
                    Ok(Response::Ok { .. }) => {
                        if ready_tx.send(Ok(())).is_err() {
                            return;
                        }
                    }
                    Ok(Response::Error { message }) => {
                        let _ = ready_tx.send(Err(ClientError::Refused(message)));
                        return;
                    }
                    Err(error) => {
                        let _ = ready_tx.send(Err(ClientError::Decode(error)));
                        return;
                    }
                }
                let writer = tokio::spawn(async move {
                    while let Some((bytes, done)) = outgoing_rx.recv().await {
                        let written = async {
                            write.write_all(&bytes).await?;
                            write.flush().await
                        }
                        .await
                        .map_err(ClientError::from);
                        let ok = written.is_ok();
                        let _ = done.send(written);
                        if !ok {
                            break;
                        }
                    }
                });
                let mut line = String::new();
                loop {
                    line.clear();
                    let read = tokio::select! {
                        biased;
                        _ = &mut cancel_rx => break,
                        read = lines.read_line(&mut line) => read,
                    };
                    match read {
                        Ok(0) => {
                            let _ = incoming_tx.send(Ok(None));
                            break;
                        }
                        Ok(_) => {
                            if let Ok(event) = serde_json::from_str(&line)
                                && incoming_tx.send(Ok(Some(event))).is_err()
                            {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = incoming_tx.send(Err(ClientError::Io(error)));
                            break;
                        }
                    }
                }
                writer.abort();
            });
        })
        .map_err(ClientError::Io)?;
    ready_rx.recv().map_err(|_| ClientError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "events thread exited")))??;
    Ok((Events { incoming: incoming_rx, _cancel: cancel_tx }, Topics { outgoing: outgoing_tx }))
}

impl Events {
    /// The next event, waiting for it; none once the daemon is gone. One a
    /// newer daemon sends that this build doesn't know is skipped.
    pub fn recv(&mut self) -> Result<Option<BusEvent>, ClientError> {
        match self.incoming.recv() {
            Ok(event) => event,
            Err(_) => Ok(None),
        }
    }

    /// The next event within `timeout`, or [`ClientError::TimedOut`] when none arrives.
    pub fn recv_timeout(&mut self, timeout: Duration) -> Result<Option<BusEvent>, ClientError> {
        match self.incoming.recv_timeout(timeout) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(ClientError::TimedOut),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
        }
    }
}

impl Topics {
    pub fn change(&mut self, change: &BusSubscription) -> Result<(), ClientError> {
        let mut line = serde_json::to_vec(change)?;
        line.push(b'\n');
        let (done_tx, done_rx) = mpsc::channel();
        let closed = || ClientError::Io(io::Error::new(io::ErrorKind::BrokenPipe, "events connection closed"));
        self.outgoing.send((line, done_tx)).map_err(|_| closed())?;
        done_rx.recv().map_err(|_| closed())?
    }
}

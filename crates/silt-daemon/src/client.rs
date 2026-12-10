use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::time::Duration;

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

/// The bus's events on a connection of their own (ADR 0171).
pub struct Events {
    lines: BufReader<Stream>,
}

/// Changes which topics an [`Events`] connection hears, from another thread
/// than the one reading it.
pub struct Topics {
    stream: Stream,
}

/// Listens to the bus's events on `topics`: `threads`, `thread:<id>`, and
/// the rest `BusEvent::topic` names.
pub fn events(socket: &Path, topics: Vec<String>) -> Result<(Events, Topics), ClientError> {
    let mut stream = connect(socket)?;
    let mut line = serde_json::to_vec(&Request::Events { topics })?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let writer = stream.try_clone()?;
    let mut lines = BufReader::new(stream);
    let mut answer = String::new();
    lines.read_line(&mut answer)?;
    match serde_json::from_str(&answer)? {
        Response::Ok { .. } => Ok((Events { lines }, Topics { stream: writer })),
        Response::Error { message } => Err(ClientError::Refused(message)),
    }
}

impl Events {
    /// The next event, waiting for it; none once the daemon is gone. One a
    /// newer daemon sends that this build doesn't know is skipped.
    pub fn recv(&mut self) -> Result<Option<BusEvent>, ClientError> {
        let mut line = String::new();
        loop {
            line.clear();
            if self.lines.read_line(&mut line)? == 0 {
                return Ok(None);
            }
            if let Ok(event) = serde_json::from_str(&line) {
                return Ok(Some(event));
            }
        }
    }
}

impl Topics {
    pub fn change(&mut self, change: &BusSubscription) -> Result<(), ClientError> {
        let mut line = serde_json::to_vec(change)?;
        line.push(b'\n');
        self.stream.write_all(&line)?;
        Ok(self.stream.flush()?)
    }
}

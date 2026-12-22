use std::env;
use std::io;
use std::path::{Path, PathBuf};

/// Where Silt keeps its data, as [`silt_os::data_dir`] says.
pub fn data_dir() -> PathBuf {
    silt_os::data_dir()
}

pub(crate) use silt_os::socket::fnv1a;
pub use silt_os::socket::socket_path_in;

pub fn socket_path() -> PathBuf {
    socket_path_in(&data_dir())
}

/// Inside Silt's sandbox: the socket that answers for this run, and the
/// run's token, which the sandbox's launch sets (ADR 0093).
pub fn run_channel() -> Option<(PathBuf, String)> {
    let socket = env::var_os("SILT_RUN_SOCKET").filter(|socket| !socket.is_empty())?;
    let token = env::var("SILT_RUN_TOKEN").ok().filter(|token| !token.is_empty())?;
    Some((PathBuf::from(socket), token))
}

/// The socket sandboxed agents reach the daemon through (ADR 0093): beside
/// the daemon's, answering only what carries a run's token.
#[cfg(unix)]
pub fn agents_socket_in(data: &Path) -> PathBuf {
    let socket = socket_path_in(data);
    let name = socket.file_stem().map(|stem| stem.to_string_lossy().replace("daemon", "")).unwrap_or_default();
    socket.with_file_name(format!("{}agents.sock", if name.is_empty() { String::new() } else { format!("{name}-") }))
}

/// Makes `dir`, or an existing one, reachable by this user alone. One owned
/// by anyone else is refused: in a shared directory it could be a trap.
pub fn make_private(dir: &Path) -> io::Result<()> {
    silt_os::make_private_dir(dir)
}

/// Where the daemon's log is kept, with the files rotated out of it before
/// (ADR 0173).
pub fn logs_dir() -> PathBuf {
    logs_dir_in(&data_dir())
}

pub fn logs_dir_in(data: &Path) -> PathBuf {
    data.join("logs")
}

/// The daemon's log: a JSON object a line.
pub fn log_path() -> PathBuf {
    logs_dir().join("daemon.jsonl")
}

/// What a daemon in the background writes past its log, as a crash's last
/// words.
pub fn stderr_log_path() -> PathBuf {
    logs_dir().join("daemon.stderr.log")
}

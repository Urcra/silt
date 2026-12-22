#[cfg(unix)]
use std::env;
use std::path::{Path, PathBuf};

/// Unix socket paths must fit in `sun_path`, 108 bytes on Linux.
#[cfg(unix)]
const SOCKET_PATH_LIMIT: usize = 100;

/// The daemon's socket: in the data dir when its path is short enough, else
/// in the runtime dir under a name derived from the data dir. Without a
/// runtime dir it goes in a directory of this user's own under the shared
/// temporary directory, never straight into it.
#[cfg(unix)]
pub fn socket_path_in(data: &Path) -> PathBuf {
    let preferred = data.join("daemon.sock");
    if preferred.as_os_str().len() <= SOCKET_PATH_LIMIT {
        return preferred;
    }
    let runtime =
        env::var_os("XDG_RUNTIME_DIR").map_or_else(|| env::temp_dir().join(format!("silt-{}", crate::uid())), PathBuf::from);
    runtime.join(format!("silt-{:016x}.sock", fnv1a(data.as_os_str().as_encoded_bytes())))
}

/// The daemon's pipe, named after the data dir, so each data dir, and each
/// test's, has its own.
#[cfg(windows)]
pub fn socket_path_in(data: &Path) -> PathBuf {
    PathBuf::from(format!(r"\\.\pipe\silt-{:016x}", fnv1a(data.as_os_str().as_encoded_bytes())))
}

pub fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3))
}

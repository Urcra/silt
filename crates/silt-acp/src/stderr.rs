//! What an agent writes on stderr: passed on to the daemon's own, as when
//! the agent inherited it, with its end kept to say why the agent failed.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::ChildStderr;
use tokio::task::JoinHandle;

/// The most of its end kept, in bytes.
pub(crate) const KEPT: usize = 2048;

/// The last [`KEPT`] bytes written.
#[derive(Debug, Default)]
pub(crate) struct Tail(Vec<u8>);

impl Tail {
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
        if self.0.len() > KEPT {
            self.0.drain(..self.0.len() - KEPT);
        }
    }

    /// From the first whole character kept.
    pub(crate) fn text(&self) -> String {
        let continues = |byte: &u8| byte & 0b1100_0000 == 0b1000_0000;
        let start = self.0.iter().position(|byte| !continues(byte)).unwrap_or(self.0.len());
        String::from_utf8_lossy(&self.0[start..]).trim().to_owned()
    }
}

/// Passes what the agent writes on to the daemon's stderr until it closes,
/// keeping its end in `tail`.
pub(crate) fn pass_on(mut stderr: ChildStderr, tail: Arc<Mutex<Tail>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut daemons = tokio::io::stderr();
        let mut chunk = [0u8; 4096];
        while let Ok(read) = stderr.read(&mut chunk).await
            && read > 0
        {
            tail.lock().unwrap_or_else(PoisonError::into_inner).push(&chunk[..read]);
            let _ = daemons.write_all(&chunk[..read]).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_is_kept() {
        let mut tail = Tail::default();
        tail.push(&[b'a'; KEPT]);
        tail.push(b"the agent crashed\n");
        let text = tail.text();
        assert_eq!(text.len(), KEPT - 1, "the most kept, less its last newline");
        assert!(text.ends_with("aaathe agent crashed"));
    }

    #[test]
    fn an_end_cut_inside_a_character_starts_after_it() {
        let mut tail = Tail::default();
        tail.push("é".repeat(KEPT).as_bytes());
        tail.push(b"!");
        let text = tail.text();
        assert!(text.starts_with('é') && text.ends_with("é!"), "{text}");
        assert_eq!(text.len(), KEPT - 1);
    }

    #[test]
    fn little_is_kept_whole() {
        let mut tail = Tail::default();
        tail.push("Error: no credentials\n".as_bytes());
        assert_eq!(tail.text(), "Error: no credentials");
        assert_eq!(Tail::default().text(), "");
    }
}

//! Newline-delimited JSON over an agent's stdio, which both direct drivers
//! speak (ADR 0236): Codex's app-server and Claude Code's stream-json.

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout};

use crate::host::HostError;


/// What the agent writes, a JSON value a line.
#[expect(dead_code, reason = "the direct drivers read with it once built")]
pub(crate) struct Reader(Lines<BufReader<ChildStdout>>);

#[expect(dead_code, reason = "the direct drivers read with it once built")]
impl Reader {
    pub(crate) fn new(stdout: ChildStdout) -> Self {
        Self(BufReader::new(stdout).lines())
    }

    /// The next value, none once the agent closed its stdout. A line that
    /// isn't JSON, such as a log line a CLI printed there, is skipped.
    pub(crate) async fn next(&mut self) -> Result<Option<Value>, HostError> {
        loop {
            let Some(line) = self.0.next_line().await.map_err(|error| HostError::Driver(error.to_string()))? else {
                return Ok(None);
            };
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            match serde_json::from_str(line) {
                Ok(value) => return Ok(Some(value)),
                Err(_) => {
                    tracing::debug!(line = %line.chars().take(200).collect::<String>(), "an agent wrote a line that isn't JSON")
                }
            }
        }
    }
}

/// Where Silt writes to the agent, a JSON value a line.
pub(crate) struct Writer<W = ChildStdin>(W);

#[expect(dead_code, reason = "the direct drivers write with it once built")]
impl<W: AsyncWrite + Unpin> Writer<W> {
    pub(crate) fn new(stdin: W) -> Self {
        Self(stdin)
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<(), HostError> {
        let mut line = serde_json::to_vec(value).map_err(|error| HostError::Driver(error.to_string()))?;
        line.push(b'\n');
        self.0.write_all(&line).await.map_err(|error| HostError::Driver(error.to_string()))?;
        self.0.flush().await.map_err(|error| HostError::Driver(error.to_string()))
    }
}

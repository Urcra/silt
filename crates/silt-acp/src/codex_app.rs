//! Codex driven through its own JSON-RPC, `codex app-server` (ADR 0236).

use tokio::process::{ChildStdin, ChildStdout};

use crate::host::{HostError, Shared, Start};

/// The session with the agent, until it ends or Silt stops it.
pub(crate) async fn serve(shared: Shared, stdin: ChildStdin, stdout: ChildStdout) -> Result<(), HostError> {
    let _ = (shared, crate::jsonl::Writer::new(stdin), crate::jsonl::Reader::new(stdout));
    Err(HostError::Driver("this driver isn't built yet".to_owned()))
}

/// The arguments the CLI starts with.
pub(crate) fn args(start: &Start) -> Vec<String> {
    let _ = start;
    vec!["app-server".to_owned()]
}

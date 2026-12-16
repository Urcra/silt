//! An agent proposes an MCP server, and the person decides in the chat
//! (ADR 0224); and the servers a thread's agent used that aren't set up on
//! this machine.

use tokio::sync::oneshot;

use crate::core::{Core, CoreError, to_response};
use crate::mcp_servers::{McpProposal, McpServer, MissingServer};
use crate::protocol::Response;

impl Core {
    /// The run's agent proposes `server`: answered once the person decides.
    pub(crate) async fn mcp_propose(&mut self, _token: &str, _server: McpServer, _why: String, reply: oneshot::Sender<Response>) {
        let _ = reply.send(to_response::<()>(Err(CoreError::Invalid("proposing a server isn't built yet".into()))));
    }

    pub(crate) fn mcp_proposals(&self, _thread: Option<&str>) -> Result<Vec<McpProposal>, CoreError> {
        Ok(Vec::new())
    }

    pub(crate) async fn mcp_proposal_answer(&mut self, _id: u64, _accept: bool, reply: oneshot::Sender<Response>) {
        let _ = reply.send(to_response::<()>(Err(CoreError::Invalid("answering a proposal isn't built yet".into()))));
    }

    pub(crate) async fn mcp_servers_missing(&self, _thread: &str) -> Result<Vec<MissingServer>, CoreError> {
        Ok(Vec::new())
    }
}

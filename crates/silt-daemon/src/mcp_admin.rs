//! Settings' view of the MCP servers set up here, and its changes to them
//! (ADR 0224).

use crate::core::{Core, CoreError};
use crate::mcp_servers::{McpServer, McpServerView};

impl Core {
    pub(crate) fn mcp_servers_list(&self) -> Result<Vec<McpServerView>, CoreError> {
        Err(CoreError::Invalid("listing servers isn't built yet".into()))
    }

    /// Adds `server`, or changes the one named `previous` into it.
    pub(crate) fn mcp_server_put(&mut self, _server: McpServer, _previous: Option<String>) -> Result<&'static str, CoreError> {
        Err(CoreError::Invalid("changing servers isn't built yet".into()))
    }

    pub(crate) fn mcp_server_remove(&mut self, _name: &str) -> Result<&'static str, CoreError> {
        Err(CoreError::Invalid("removing servers isn't built yet".into()))
    }
}

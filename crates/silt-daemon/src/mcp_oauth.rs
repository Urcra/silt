//! Signing in to MCP servers with OAuth, run by the daemon (ADR 0224), and
//! asking a URL or a command what it needs before it's added.

use std::future::Future;

use crate::core::{Core, CoreError};
use crate::mcp_servers::{McpServer, Probe, ServerSignIn};

/// Whether Silt holds the sign-in `server` needs on this machine.
pub fn sign_in_state(_data_dir: &std::path::Path, server: &McpServer) -> ServerSignIn {
    if server.oauth.is_some() { ServerSignIn::Needed } else { ServerSignIn::NotNeeded }
}

impl Core {
    /// What `target`, a URL or a command line, needs before it's added.
    pub(crate) fn mcp_probe(
        &self,
        _target: String,
    ) -> Result<impl Future<Output = Result<Probe, CoreError>> + Send + 'static, CoreError> {
        Ok(async move { Err(CoreError::Invalid("probing a server isn't built yet".into())) })
    }

    /// Starts signing in to server `name`: the page to open in the browser.
    pub(crate) fn mcp_sign_in(
        &self,
        _name: &str,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        Ok(async move { Err(CoreError::Invalid("signing in isn't built yet".into())) })
    }

    pub(crate) fn mcp_sign_out(&self, _name: &str) -> Result<&'static str, CoreError> {
        Err(CoreError::Invalid("signing out isn't built yet".into()))
    }

    /// Finishes a sign-in from the authorization server's redirect: the
    /// text the browser's tab shows.
    pub(crate) fn mcp_oauth_callback(
        &self,
        _state: String,
        _code: Option<String>,
        _error: Option<String>,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        Ok(async move { Err(CoreError::Invalid("signing in isn't built yet".into())) })
    }
}

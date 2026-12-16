//! The MCP servers agent CLIs' own configuration names, to set up in Silt
//! with their secrets left where they are (ADR 0224).

use crate::core::{Core, CoreError};
use crate::mcp_servers::Importable;

impl Core {
    pub(crate) fn mcp_importable(&self) -> Result<Vec<Importable>, CoreError> {
        Ok(Vec::new())
    }
}

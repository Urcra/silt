//! Calls a tool of an MCP server the client gave the session, as a real
//! agent would, so Silt's own tools can be tested through an agent run.

use std::path::Path;

use agent_client_protocol::v1::schema::McpServer;
use serde_json::Value;

/// The text of `tool`'s answer from the session's server named `silt`, or
/// why it failed.
pub(crate) fn call(servers: &[McpServer], cwd: &Path, tool: &str, arguments: Value) -> Result<String, String> {
    call_named(servers, "silt", cwd, tool, arguments)
}

pub(crate) fn call_named(servers: &[McpServer], name: &str, cwd: &Path, tool: &str, arguments: Value) -> Result<String, String> {
    let in_session = servers.iter().find_map(|server| match server {
        McpServer::Stdio(stdio) if stdio.name == name => Some(stdio),
        _ => None,
    });
    let server = match in_session {
        Some(server) => Server {
            command: server.command.to_string_lossy().into_owned(),
            args: server.args.clone(),
            env: server.env.iter().map(|variable| (variable.name.clone(), variable.value.clone())).collect(),
        },
        None => on_command_line(name).ok_or_else(|| format!("the session has no {name} MCP server"))?,
    };
    silt_fake_agent::call_tool(&server.command, &server.args, &server.env, cwd, tool, arguments)
}

struct Server {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

/// Silt's server as Copilot is given it: on its command line, not in the session.
fn on_command_line(name: &str) -> Option<Server> {
    let config = std::env::args().skip_while(|arg| arg != "--additional-mcp-config").nth(1)?;
    let config: Value = serde_json::from_str(&config).ok()?;
    let server = &config["mcpServers"][name];
    let strings = |value: &Value| value.as_str().map(str::to_owned);
    Some(Server {
        command: strings(&server["command"])?,
        args: server["args"].as_array()?.iter().filter_map(strings).collect(),
        env: server["env"]
            .as_object()
            .map(|env| env.iter().filter_map(|(name, value)| Some((name.clone(), strings(value)?))).collect())
            .unwrap_or_default(),
    })
}

/// A 1×1 PNG, for an agent showing an image.
pub(crate) const PIXEL_PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78,
    0x9c, 0x63, 0xb8, 0xd9, 0x61, 0xf5, 0x1f, 0x00, 0x06, 0x74, 0x02, 0x9b, 0xdc, 0x99, 0x50, 0x13, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

//! A local MCP server for the tests of servers run in a sandbox and of
//! plugins that wrap one (ADR 0224, ADR 0104): over stdio, one tool, `peek`,
//! which says whether it could read `path` and reach `host`:`port` from
//! where it runs, and how many calls this process has answered.

use std::io::{BufRead as _, Write as _};

use serde_json::{Value, json};

fn peek(arguments: &Value, calls: u32) -> String {
    let path = arguments.get("path").and_then(Value::as_str).unwrap_or_default();
    let read = std::fs::read(path).is_ok();
    let host = arguments.get("host").and_then(Value::as_str).unwrap_or_default();
    let port = if arguments.get("proxy").and_then(Value::as_bool) == Some(true) {
        std::env::var("HTTP_PROXY").ok().and_then(|proxy| proxy.rsplit_once(':')?.1.parse().ok()).unwrap_or(0)
    } else {
        arguments.get("port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).unwrap_or(80)
    };
    let reached = !host.is_empty()
        && port != 0
        && std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
            .ok()
            .and_then(|mut addresses| addresses.next())
            .is_some_and(|address| std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_secs(2)).is_ok());
    let said = |yes: bool| if yes { "yes" } else { "no" };
    format!("read {path}: {}; reached {host}:{port}: {}; call {calls}", said(read), said(reached))
}

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut calls = 0;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = message.get("id").cloned() else { continue };
        let result = match message.get("method").and_then(Value::as_str) {
            Some("initialize") => {
                json!({"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "fake-mcp", "version": "1"}})
            }
            Some("tools/list") => {
                json!({"tools": [{"name": "peek", "description": "Says what it can read and reach", "inputSchema": {"type": "object"}}]})
            }
            Some("tools/call") => {
                calls += 1;
                let arguments = message.pointer("/params/arguments").cloned().unwrap_or(Value::Null);
                json!({"content": [{"type": "text", "text": peek(&arguments, calls)}]})
            }
            _ => json!({}),
        };
        let _ = writeln!(stdout, "{}", json!({"jsonrpc": "2.0", "id": id, "result": result}));
        let _ = stdout.flush();
    }
}

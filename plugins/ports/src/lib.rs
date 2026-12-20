//! Ports, shipped with Silt (ADR 0234): an agent asks to reach a port on
//! this machine's localhost, or local servers, and Silt lets its sandbox
//! reach it from the agent's next restart once the workspace's rules or the
//! person allow it.

use std::collections::BTreeMap;

use silt_plugin_api::{Block, Call, Card, Context, Effect, Output, Plugin, Tone, Tool, Value, json, reach};

struct Ports;

/// What `local-servers` asks for: every port but those already running,
/// well-known services' and Silt's own.
const LOCAL_SERVERS: &str = "local-servers";

/// A port, or local servers for `None`, and why.
fn asked(input: &Value) -> Result<(Option<u16>, String), String> {
    let reason = input.get("reason").and_then(Value::as_str).unwrap_or("").trim().to_owned();
    if input.get("local_servers").and_then(Value::as_bool).unwrap_or(false) {
        return Ok((None, reason));
    }
    let port = input
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port != 0)
        .ok_or("give `port`, from 1 to 65535, or `local_servers: true`")?;
    Ok((Some(port), reason))
}

fn what(port: Option<u16>) -> String {
    port.map_or_else(|| "local servers".to_owned(), |port| format!("localhost:{port}"))
}

impl Plugin for Ports {
    fn tools() -> Vec<Tool> {
        vec![Tool {
            name: "request".into(),
            description: "Ask to reach a port on this machine's localhost from Silt's sandbox: a database or service \
                          the work needs (give `port`), or the test and dev servers you start yourself (give \
                          `local_servers: true`, which also reaches servers on random ports). Ask BEFORE starting \
                          servers you'll connect to: once it's allowed, end your turn, and you're restarted with it, \
                          which stops what you started. Your session goes on."
                .into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "port": {"type": "integer", "minimum": 1, "maximum": 65535, "description": "The port on localhost"},
                    "local_servers": {
                        "type": "boolean",
                        "default": false,
                        "description": "Every port but those already running, well-known services' and Silt's own, for servers you start yourself"
                    },
                    "reason": {"type": "string", "description": "Why you need it, for the person deciding"}
                },
                "required": ["reason"]
            }),
            action: "request".into(),
        }]
    }

    fn prepare(tool: &str, input: &Value, _context: &Context) -> Result<Call, String> {
        if tool != "request" {
            return Err(format!("no tool {tool}"));
        }
        let (port, reason) = asked(input)?;
        let mut blocks = vec![Block::Fields {
            pairs: vec![(
                "Reach".to_owned(),
                port.map_or_else(
                    || "local servers: every port but those running now, well-known services' and Silt's own".to_owned(),
                    |port| format!("localhost:{port} on this machine"),
                ),
            )],
        }];
        if !reason.is_empty() {
            blocks.push(Block::Note { tone: Tone::Neutral, text: format!("The agent says: {reason}") });
        }
        blocks.push(Block::Note {
            tone: Tone::Warn,
            text: match port {
                Some(port) => format!(
                    "Whatever listens on localhost:{port} answers the agent, with what it lets anyone on this machine do: \
                     a database that trusts local connections gives it all its data."
                ),
                None => "The agent can then also reach a service you start on this machine after this, unless it's a \
                         well-known one (databases, queues, local models). Where the agent has a localhost of its own, \
                         as on Linux, it needs nothing more."
                    .to_owned(),
            },
        });
        blocks.push(Block::Note {
            tone: Tone::Neutral,
            text: "The agent is restarted with it when its turn ends, which stops what it started, and its session goes on."
                .into(),
        });
        let field = port.map_or_else(|| LOCAL_SERVERS.to_owned(), |port| port.to_string());
        Ok(Call {
            action: "request".into(),
            fields: BTreeMap::from([("port".to_owned(), field.into())]),
            card: Card { title: format!("Let the agent reach {}", what(port)), blocks },
            effects: vec![match port {
                Some(port) => Effect::ReachPort { port },
                None => Effect::ReachLocalServers,
            }],
        })
    }

    fn run(tool: &str, _input: &Value, call: &Call, _context: &Context) -> Result<Output, String> {
        if tool != "request" {
            return Err(format!("no tool {tool}"));
        }
        let port = match call.effects.first() {
            Some(Effect::ReachPort { port }) => Some(*port),
            Some(Effect::ReachLocalServers) => None,
            _ => return Err("this call names no port".into()),
        };
        match port {
            Some(port) => reach::grant_port(port)?,
            None => reach::grant_local_servers()?,
        }
        Ok(Output::text(format!(
            "{} is granted. End your turn now: you're restarted with it, and your session goes on. Start again any \
             server you had running: the restart stops it.",
            what(port)
        )))
    }
}

silt_plugin_api::export!(Ports);

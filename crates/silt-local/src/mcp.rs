//! The MCP servers a session is given, such as `silt mcp`, and their tools
//! offered to the model beside `local`'s own (ADR 0092, ADR 0229).
//!
//! Every tool definition goes with every request, and Silt's server alone
//! has dozens. When all of them would take more than a share of the
//! context, a core set is offered whole and the rest through
//! [`FIND_TOOLS`] and [`CALL_TOOL`], so a small model's context isn't spent
//! on tools it doesn't use, and the offered set stays the same all session,
//! which keeps the prompt's prefix cached.

use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::v1::schema::{McpServer, McpServerStdio};
use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::{RoleClient, transport};
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::model::cancelled;
use crate::tools::Outcome;

/// The meta-tool that lists the tools not offered whole.
pub const FIND_TOOLS: &str = "find_tools";
/// The meta-tool that calls one of those.
pub const CALL_TOOL: &str = "call_tool";
/// Tools offered whole even when the rest are found and called, as the ones
/// an agent in Silt reaches for: history across compaction, other agents,
/// memory and skills.
const CORE: &[&str] = &[
    "silt_history_search",
    "silt_history_read",
    "silt_thread_search",
    "silt_file_history",
    "silt_askable",
    "silt_ask",
    "silt_ask_wait",
    "silt_memory_search",
    "silt_memory_read",
    "silt_memory_write",
    "silt_skills",
    "silt_use_skill",
];
/// The share of the context the tool definitions may take before the rest
/// are found and called instead.
const MOST_SHARE: u64 = 12;
/// Bytes per token, guessed large as JSON schemas are dense.
const BYTES_PER_TOKEN: u64 = 3;
const START_LIMIT: Duration = Duration::from_secs(30);
const CALL_LIMIT: Duration = Duration::from_secs(600);
const MOST_RESULT_BYTES: usize = 64 * 1024;
const MOST_FOUND: usize = 6;

type Client = RunningService<RoleClient, ()>;

/// One server's tool, under the name the model calls it by.
#[derive(Debug, Clone, PartialEq)]
pub struct Tool {
    /// The name offered: the server's own, or `<server>_<tool>` where that
    /// would clash with another.
    pub name: String,
    pub server: String,
    /// The name the server knows it by.
    pub remote: String,
    pub description: String,
    pub schema: Value,
    /// The server marks it as only reading (`readOnlyHint`).
    pub reads: bool,
}

impl Tool {
    fn definition(&self) -> Value {
        json!({"type": "function", "function": {
            "name": self.name,
            "description": self.description,
            "parameters": self.schema,
        }})
    }
}

struct Server {
    name: String,
    client: Client,
}

/// A session's MCP servers, started with it.
#[derive(Default)]
pub struct Servers {
    servers: Vec<Arc<Server>>,
    tools: Vec<Tool>,
    /// What the servers say about using their tools.
    pub instructions: Vec<(String, String)>,
    /// Servers that didn't start, and why.
    pub failed: Vec<(String, String)>,
}

impl std::fmt::Debug for Servers {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Servers").field("tools", &self.tools.len()).field("failed", &self.failed).finish()
    }
}

impl Servers {
    /// Starts each server given, listing its tools; one that fails is
    /// noted and left out.
    pub async fn start(given: &[McpServer]) -> Self {
        let mut servers = Self::default();
        let mut listed = Vec::new();
        for server in given {
            let name = name_of(server);
            match tokio::time::timeout(START_LIMIT, connect(server)).await {
                Ok(Ok(client)) => match tokio::time::timeout(START_LIMIT, client.list_all_tools()).await {
                    Ok(Ok(tools)) => {
                        if let Some(instructions) = client.peer_info().and_then(|info| info.instructions.clone())
                            && !instructions.trim().is_empty()
                        {
                            servers.instructions.push((name.clone(), instructions));
                        }
                        listed.extend(tools.into_iter().map(|tool| (name.clone(), tool)));
                        servers.servers.push(Arc::new(Server { name, client }));
                    }
                    Ok(Err(error)) => servers.failed.push((name, error.to_string())),
                    Err(_) => servers.failed.push((name, "didn't list its tools in time".into())),
                },
                Ok(Err(why)) => servers.failed.push((name, why)),
                Err(_) => servers.failed.push((name, "didn't start in time".into())),
            }
        }
        servers.tools = named(listed.into_iter().map(|(server, tool)| from_rmcp(server, tool)).collect());
        servers
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    pub fn find(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// The definitions to offer with a model of `context` tokens.
    pub fn definitions(&self, context: u64) -> Vec<Value> {
        offered(&self.tools, context)
    }

    /// The tools matching `query`, as [`FIND_TOOLS`] answers.
    pub fn found(&self, query: &str) -> String {
        let found = search(&self.tools, query);
        if found.is_empty() {
            return format!("No tool matches \"{query}\". The tools: {}", names(&self.tools));
        }
        found
            .iter()
            .map(|tool| format!("## {}\n{}\nArguments (JSON Schema): {}", tool.name, tool.description, tool.schema))
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// Calls `tool` with `arguments`, until it answers, `cancel` says stop,
    /// or ten minutes pass.
    pub async fn call(&self, tool: &Tool, arguments: Value, cancel: watch::Receiver<bool>) -> Outcome {
        let Some(server) = self.servers.iter().find(|server| server.name == tool.server) else {
            return Outcome::failed(format!("{} isn't running", tool.server));
        };
        let arguments = match arguments {
            Value::Object(object) => Some(object),
            Value::Null => None,
            other => return Outcome::failed(format!("{}'s arguments must be an object, not {other}", tool.name)),
        };
        let mut params = CallToolRequestParams::new(tool.remote.clone());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        let called = tokio::select! {
            called = tokio::time::timeout(CALL_LIMIT, server.client.call_tool(params)) => called,
            () = cancelled(cancel) => return Outcome::failed("cancelled"),
        };
        match called {
            Err(_) => Outcome::failed(format!("{} didn't answer within {} minutes", tool.name, CALL_LIMIT.as_secs() / 60)),
            Ok(Err(error)) => Outcome::failed(error.to_string()),
            Ok(Ok(result)) => {
                let answer = serde_json::to_value(&result).unwrap_or_default();
                let text = capped(&result_text(&answer));
                if answer["isError"].as_bool() == Some(true) { Outcome::failed(text) } else { Outcome::ok(text) }
            }
        }
    }
}

fn name_of(server: &McpServer) -> String {
    match server {
        McpServer::Stdio(stdio) => stdio.name.clone(),
        McpServer::Http(http) => http.name.clone(),
        McpServer::Sse(sse) => sse.name.clone(),
        _ => "mcp".into(),
    }
}

/// The program a stdio server runs, looked up as the system would: on
/// Windows a bare `npx` is `npx.cmd`, which isn't found by its name alone.
fn program(stdio: &McpServerStdio) -> std::path::PathBuf {
    let mut env: Vec<(String, String)> =
        stdio.env.iter().map(|variable| (variable.name.clone(), variable.value.clone())).collect();
    env.push(("PATH".to_owned(), silt_os::program_path().to_string_lossy().into_owned()));
    silt_os::program_in(&stdio.command.to_string_lossy(), &env)
}

async fn connect(server: &McpServer) -> Result<Client, String> {
    match server {
        McpServer::Stdio(stdio) => {
            let mut command = tokio::process::Command::new(program(stdio));
            command.args(&stdio.args).stderr(std::process::Stdio::null()).kill_on_drop(true);
            for variable in &stdio.env {
                command.env(&variable.name, &variable.value);
            }
            let child = transport::TokioChildProcess::new(command)
                .map_err(|error| format!("couldn't start {}: {error}", stdio.command.display()))?;
            ().serve(child).await.map_err(|error| error.to_string())
        }
        McpServer::Http(http) => {
            let mut headers = reqwest::header::HeaderMap::new();
            for header in &http.headers {
                let name = reqwest::header::HeaderName::from_bytes(header.name.as_bytes()).map_err(|error| error.to_string())?;
                let value = reqwest::header::HeaderValue::from_str(&header.value).map_err(|error| error.to_string())?;
                headers.insert(name, value);
            }
            let client = reqwest::Client::builder().default_headers(headers).build().map_err(|error| error.to_string())?;
            let config = transport::streamable_http_client::StreamableHttpClientTransportConfig::with_uri(http.url.clone());
            ().serve(transport::StreamableHttpClientTransport::with_client(client, config))
                .await
                .map_err(|error| error.to_string())
        }
        _ => Err("only stdio and HTTP servers are supported".into()),
    }
}

fn from_rmcp(server: String, tool: rmcp::model::Tool) -> Tool {
    let reads = tool.annotations.as_ref().and_then(|annotations| annotations.read_only_hint) == Some(true);
    let remote = tool.name.to_string();
    Tool {
        name: remote.clone(),
        server,
        remote,
        description: tool.description.map(|description| description.to_string()).unwrap_or_default(),
        schema: Value::Object((*tool.input_schema).clone()),
        reads,
    }
}

/// The tools under names that are unique, and none of `local`'s own: a
/// clash is renamed `<server>_<tool>`. Names keep to what OpenAI's API takes.
fn named(tools: Vec<Tool>) -> Vec<Tool> {
    let own = crate::tools::NAMES;
    let mut taken: Vec<String> = own.iter().map(|name| (*name).to_owned()).chain([FIND_TOOLS.into(), CALL_TOOL.into()]).collect();
    tools
        .into_iter()
        .map(|mut tool| {
            let plain = sanitized(&tool.remote);
            tool.name = if taken.contains(&plain) { sanitized(&format!("{}_{}", tool.server, tool.remote)) } else { plain };
            taken.push(tool.name.clone());
            tool
        })
        .collect()
}

fn sanitized(name: &str) -> String {
    let name: String =
        name.chars().map(|char| if char.is_ascii_alphanumeric() || char == '_' || char == '-' { char } else { '_' }).collect();
    name.chars().take(64).collect()
}

fn size(definitions: &[Value]) -> u64 {
    serde_json::to_vec(definitions).map_or(0, |bytes| bytes.len() as u64)
}

fn too_large(definitions: &[Value], context: u64) -> bool {
    size(definitions).div_ceil(BYTES_PER_TOKEN).saturating_mul(100) > context.saturating_mul(MOST_SHARE)
}

fn defers(tools: &[Tool], context: u64) -> bool {
    too_large(&tools.iter().map(Tool::definition).collect::<Vec<_>>(), context)
}

fn offered(tools: &[Tool], context: u64) -> Vec<Value> {
    if !defers(tools, context) {
        return tools.iter().map(Tool::definition).collect();
    }
    let (mut core, mut rest): (Vec<&Tool>, Vec<&Tool>) = tools.iter().partition(|tool| CORE.contains(&tool.remote.as_str()));
    // On a context too small even for the core, every tool is found and called.
    let core_definitions: Vec<Value> = core.iter().map(|tool| tool.definition()).collect();
    if too_large(&core_definitions, context) {
        rest.append(&mut core);
    }
    let mut definitions: Vec<Value> = core.iter().map(|tool| tool.definition()).collect();
    if !rest.is_empty() {
        definitions.push(json!({"type": "function", "function": {
            "name": FIND_TOOLS,
            "description": format!("Find more tools by what they do, and see their arguments; then use one with {CALL_TOOL}. \
                They are: {}", rest.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>().join(", ")),
            "parameters": {"type": "object", "properties": {
                "query": {"type": "string", "description": "Words for what you need, or a tool's name"}
            }, "required": ["query"]},
        }}));
        definitions.push(json!({"type": "function", "function": {
            "name": CALL_TOOL,
            "description": format!("Use a tool {FIND_TOOLS} lists, with its arguments"),
            "parameters": {"type": "object", "properties": {
                "tool": {"type": "string", "description": "The tool's name"},
                "arguments": {"type": "object", "description": "Its arguments, as its schema says"}
            }, "required": ["tool"]},
        }}));
    }
    definitions
}

fn names(tools: &[Tool]) -> String {
    tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// The tools a query matches best: by name first, then by the words of
/// their descriptions.
fn search<'a>(tools: &'a [Tool], query: &str) -> Vec<&'a Tool> {
    let query = query.to_lowercase();
    if let Some(exact) = tools.iter().find(|tool| tool.name.to_lowercase() == query) {
        return vec![exact];
    }
    let words: Vec<&str> = query.split(|char: char| !char.is_alphanumeric()).filter(|word| word.len() > 1).collect();
    let mut scored: Vec<(usize, &Tool)> = tools
        .iter()
        .map(|tool| {
            let name = tool.name.to_lowercase();
            let description = tool.description.to_lowercase();
            let score =
                words.iter().map(|word| if name.contains(word) { 3 } else { usize::from(description.contains(word)) }).sum();
            (score, tool)
        })
        .filter(|(score, _)| *score > 0)
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().take(MOST_FOUND).map(|(_, tool)| tool).collect()
}

/// A result's text: its text blocks, else its structured content; images
/// and other blocks are named, not sent.
fn result_text(answer: &Value) -> String {
    let mut parts = Vec::new();
    for block in answer["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => parts.push(block["text"].as_str().unwrap_or_default().to_owned()),
            Some(kind) => parts.push(format!("[{kind} left out]")),
            None => {}
        }
    }
    if parts.iter().all(|part| part.starts_with('[')) && !answer["structuredContent"].is_null() {
        parts.push(answer["structuredContent"].to_string());
    }
    if parts.is_empty() { "(no output)".into() } else { parts.join("\n") }
}

fn capped(text: &str) -> String {
    if text.len() <= MOST_RESULT_BYTES {
        return text.to_owned();
    }
    let mut end = MOST_RESULT_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[… {} more bytes cut]", &text[..end], text.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(server: &str, name: &str, description: &str) -> Tool {
        Tool {
            name: name.into(),
            server: server.into(),
            remote: name.into(),
            description: description.into(),
            schema: json!({"type": "object", "properties": {"query": {"type": "string", "description": "x".repeat(400)}}}),
            reads: true,
        }
    }

    #[test]
    fn a_name_that_clashes_is_put_under_its_server() {
        let tools = named(vec![tool("silt", "read_file", ""), tool("a", "x.y", ""), tool("b", "x_y", "")]);
        let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["silt_read_file", "x_y", "b_x_y"]);
    }

    #[test]
    fn many_tools_on_a_small_context_are_found_and_called_but_the_core_stays_whole() {
        let mut tools = vec![tool("silt", "silt_history_search", "search history")];
        tools.extend((0..40).map(|n| tool("silt", &format!("github_{n}"), "a forge tool")));
        let names = |definitions: Vec<Value>| -> Vec<String> {
            definitions.iter().map(|definition| definition["function"]["name"].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(names(offered(&tools, 1_000_000)).len(), 41, "a large context takes them all");
        assert_eq!(names(offered(&tools, 32_768)), ["silt_history_search", FIND_TOOLS, CALL_TOOL]);
        assert_eq!(names(offered(&tools, 1_024)), [FIND_TOOLS, CALL_TOOL], "a tiny context finds even the core");
    }

    #[test]
    fn finding_takes_a_name_or_words() {
        let tools = vec![tool("s", "github_pulls", "List pull requests"), tool("s", "silt_show", "Show an image")];
        assert_eq!(search(&tools, "github_pulls")[0].name, "github_pulls");
        assert_eq!(search(&tools, "show me an image")[0].name, "silt_show");
        assert!(search(&tools, "zzz").is_empty());
    }

    #[test]
    fn a_result_is_its_text_with_images_named() {
        let answer = json!({"content": [{"type": "text", "text": "hi"}, {"type": "image", "data": "…"}]});
        assert_eq!(result_text(&answer), "hi\n[image left out]");
        assert_eq!(result_text(&json!({"content": [], "structuredContent": {"a": 1}})), "{\"a\":1}");
    }
}

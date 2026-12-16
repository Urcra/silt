//! Agents' calls to the MCP servers the person set up (ADR 0224): each
//! decided by its tool's rule, asked as a plugin's call is, and run by the
//! daemon's client of the server, so its credentials stay the daemon's.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use silt_store::{GrantRecord, PluginCallRecord};
use tokio::sync::{oneshot, watch};

use super::Outcome;
use super::calls::{GrantScope, WAIT, end};
use crate::CoreError;
use crate::core::{Core, now_ms, to_response};
use crate::mcp_servers::{Clients, McpServer};
use crate::protocol::{BusEvent, Response};

/// The kind a server call is kept as among plugin calls.
pub(super) const KIND: &str = "mcp";
/// The most of a result's text kept with the call, for the person to read.
const KEPT_CHARS: usize = 16 * 1024;

/// What a server's proxy gets back for a call: how it went, and, when it
/// ran, the server's whole result, images included.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerAnswer {
    pub outcome: Outcome,
    #[serde(default)]
    pub result: Option<Value>,
}

/// A call to a server, as kept with the run's plugin calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ServerRequest {
    /// The server's name, under the key every kind of call names its plugin by.
    pub plugin: String,
    pub tool: String,
    /// Its URL or command line.
    pub target: String,
    pub input: Value,
    /// The server marked the tool as only reading, when it was listed.
    pub read_only: bool,
}

/// What `plugin` a grant for server `name`'s calls names.
fn granted_as(name: &str) -> String {
    format!("{KIND}:{name}")
}

impl Core {
    /// The tools of server `name`, for a run in a workspace it's on in;
    /// listed off the event loop, as starting a server may take a while.
    pub(crate) async fn server_tools(&self, token: &str, name: &str, reply: oneshot::Sender<Response>) {
        let server = match self.run_of(token).await.and_then(|(_, workspace, _)| self.agent_server(&workspace, name)) {
            Ok(server) => server,
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
                return;
            }
        };
        let clients = Arc::clone(&self.mcp_clients);
        tokio::spawn(async move {
            let _ = reply.send(to_response(clients.tools(&server).await.map_err(CoreError::Invalid)));
        });
    }

    /// Calls `tool` of server `name` for a run, or makes it an approval to
    /// wait on.
    pub(crate) async fn server_call(
        &mut self,
        token: &str,
        name: &str,
        tool: &str,
        input: Value,
        reply: oneshot::Sender<Response>,
    ) {
        match self.start_server_call(token, name, tool, input).await {
            Ok((id, channel)) => answer_when_done(channel, id, Arc::clone(&self.mcp_clients), reply),
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
            }
        }
    }

    /// Waits on a server call the run made earlier, as `plugin_wait` does,
    /// with the server's whole result once it ran.
    pub(crate) async fn server_wait(&mut self, token: &str, approval: u64, reply: oneshot::Sender<Response>) {
        let (waited, answer) = oneshot::channel();
        self.plugin_wait(token, approval, waited).await;
        let clients = Arc::clone(&self.mcp_clients);
        tokio::spawn(async move {
            let response = match answer.await {
                Ok(Response::Ok { data }) => match serde_json::from_value::<Outcome>(data) {
                    Ok(outcome) => {
                        let result = matches!(outcome, Outcome::Done { .. })
                            .then(|| clients.take_result(i64::try_from(approval).unwrap_or_default()))
                            .flatten();
                        Response::ok(ServerAnswer { outcome, result })
                    }
                    Err(error) => Response::error(error.to_string()),
                },
                Ok(other) => other,
                Err(_) => Response::error("the call's wait ended without an answer"),
            };
            let _ = reply.send(response);
        });
    }

    async fn start_server_call(
        &mut self,
        token: &str,
        name: &str,
        tool: &str,
        input: Value,
    ) -> Result<(i64, Arc<watch::Sender<Option<Outcome>>>), CoreError> {
        let (thread, workspace, run_hash) = self.run_of(token).await?;
        let server = self.agent_server(&workspace, name)?;
        // Decided by the tools it listed last: one never listed is asked.
        let read_only = self.mcp_clients.read_only(&server.name, tool).await.unwrap_or(false);
        let request = ServerRequest {
            plugin: server.name.clone(),
            tool: tool.to_owned(),
            target: server.target(),
            input: input.clone(),
            read_only,
        };
        let now = now_ms();
        let mut call = PluginCallRecord {
            id: 0,
            thread,
            run_hash: run_hash.clone(),
            workspace,
            request: serde_json::to_string(&request).unwrap_or_default(),
            hash: String::new(),
            change: !read_only,
            asked: false,
            state: "running".into(),
            outcome: None,
            grant: None,
            created_ms: now,
            answered_ms: None,
            kind: KIND.into(),
        };
        call.hash = blake3::hash(call.request.as_bytes()).to_hex().to_string();
        let mut ask = match server.rule_for(tool, read_only) {
            silt_plugin::Rule::Never => {
                call.state = "ended".into();
                let outcome = Outcome::Refused { why: format!("your rule for {name}'s {tool} is never") };
                call.outcome = Some(serde_json::to_string(&outcome).unwrap_or_default());
                let id = self.store.add_plugin_call(&call).await?;
                self.announce(BusEvent::Approvals);
                return Ok((id, Arc::new(watch::channel(Some(outcome)).0)));
            }
            silt_plugin::Rule::Allow => false,
            silt_plugin::Rule::Ask => true,
        };
        if ask {
            let grant = self.store.grant_for(thread, &run_hash, &granted_as(name), "", call.change, Some(tool), now).await?;
            if let Some(grant) = grant {
                ask = false;
                call.grant = Some(grant.id);
            }
        }
        call.asked = ask;
        if ask {
            call.state = "pending".into();
        }
        let id = self.store.add_plugin_call(&call).await?;
        let channel = self.approvals.channel(id);
        self.announce(BusEvent::Approvals);
        if !ask {
            self.run_server_call(id, server, request, Arc::clone(&channel));
        }
        Ok((id, channel))
    }

    /// The person approved an agent's call to a server: grant what they
    /// chose, then run it as it was asked.
    pub(super) async fn approve_server_call(
        &mut self,
        call: PluginCallRecord,
        grant: Option<GrantScope>,
        channel: Arc<watch::Sender<Option<Outcome>>>,
        now: i64,
    ) -> Result<(), CoreError> {
        let request: ServerRequest =
            serde_json::from_str(&call.request).map_err(|_| CoreError::Invalid("this approval's call can't be read".into()))?;
        let until = match grant {
            None => None,
            Some(GrantScope::Always) => {
                let tool = request.tool.clone();
                crate::mcp_servers::update(&self.data_dir, &request.plugin, |server| {
                    server.rules.insert(tool, silt_plugin::Rule::Allow);
                })?;
                None
            }
            Some(GrantScope::Workspace) => {
                return Err(CoreError::Invalid("only a folder can be granted always in its workspace".into()));
            }
            Some(GrantScope::Run) => Some((Some(call.run_hash.clone()), None)),
            Some(GrantScope::Thread { minutes }) => Some((None, Some(now + i64::from(minutes.clamp(1, 24 * 60)) * 60_000))),
        };
        if let Some((run_hash, until_ms)) = until {
            self.store
                .add_grant(&GrantRecord {
                    id: 0,
                    thread: call.thread,
                    run_hash,
                    plugin: granted_as(&request.plugin),
                    environment: String::new(),
                    change: call.change,
                    created_ms: now,
                    until_ms,
                    revoked_ms: None,
                    from_call: call.id,
                    action: Some(request.tool.clone()),
                })
                .await?;
        }
        let server = crate::mcp_servers::servers(&self.data_dir)
            .into_iter()
            .find(|server| server.name == request.plugin)
            .ok_or_else(|| CoreError::Invalid(format!("the MCP server {} isn't set up any more", request.plugin)))?;
        self.store.set_plugin_call(call.id, "running", None, Some(now)).await?;
        self.run_server_call(call.id, server, request, channel);
        self.announce(BusEvent::Approvals);
        Ok(())
    }

    /// Runs call `id` on the server's client, and ends it with how it went.
    fn run_server_call(&self, id: i64, server: McpServer, request: ServerRequest, channel: Arc<watch::Sender<Option<Outcome>>>) {
        let (store, bus, clients) = (self.store.clone(), self.bus.clone(), Arc::clone(&self.mcp_clients));
        tokio::spawn(async move {
            let outcome = match clients.call(&server, &request.tool, request.input).await {
                Ok(result) => {
                    let output = kept_text(&result);
                    clients.keep_result(id, result);
                    Outcome::Done { output }
                }
                Err(error) => Outcome::Unknown { why: format!("{} didn't answer: {error}", server.name) },
            };
            end(&store, &bus, &channel, id, outcome).await;
        });
    }
}

/// Answers `reply` once call `id` has an outcome, or after [`WAIT`] with
/// its being pending, with the whole result when it ran.
fn answer_when_done(
    outcome: Arc<watch::Sender<Option<Outcome>>>,
    id: i64,
    clients: Arc<Clients>,
    reply: oneshot::Sender<Response>,
) {
    let mut seen = outcome.subscribe();
    tokio::spawn(async move {
        let done = tokio::time::timeout(WAIT, seen.wait_for(Option::is_some)).await;
        let pending = Outcome::Pending { approval: u64::try_from(id).unwrap_or_default() };
        let outcome = match done {
            Ok(Ok(outcome)) => outcome.clone().unwrap_or(pending),
            _ => pending,
        };
        let result = matches!(outcome, Outcome::Done { .. }).then(|| clients.take_result(id)).flatten();
        let _ = reply.send(Response::ok(ServerAnswer { outcome, result }));
    });
}

/// A result's text as the person reads it with the call: its text blocks,
/// and a word for each other block.
fn kept_text(result: &Value) -> String {
    let mut parts = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => parts.push(block["text"].as_str().unwrap_or_default().to_owned()),
            Some(kind) => parts.push(format!("[{kind}]")),
            None => {}
        }
    }
    let mut text = parts.join("\n");
    if result["isError"].as_bool().unwrap_or_default() {
        text = format!("The server answered with an error: {text}");
    }
    if text.chars().count() > KEPT_CHARS {
        text = text.chars().take(KEPT_CHARS).collect::<String>() + "…";
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_results_kept_text_is_its_text_with_a_word_for_the_rest() {
        let result = json!({"content": [{"type": "text", "text": "rendered"}, {"type": "image", "data": "AAAA", "mimeType": "image/png"}]});
        assert_eq!(kept_text(&result), "rendered\n[image]");
        let failed = json!({"content": [{"type": "text", "text": "no scene"}], "isError": true});
        assert_eq!(kept_text(&failed), "The server answered with an error: no scene");
    }
}

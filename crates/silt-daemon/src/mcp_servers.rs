//! MCP servers the person sets up on this machine (ADR 0224, ADR 0080), and
//! the daemon as their client. Agents in the workspaces a server is on in
//! get its tools under its own name, each call through Silt's approvals; a
//! page reaches only the tools the person ticked for pages, and every
//! action is confirmed by the viewer in the page holding it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rmcp::RoleClient;
use rmcp::ServiceExt as _;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::core::{Core, CoreError};
use crate::design::{read_capped, write_atomically};

/// Where this machine keeps its MCP servers; never synced.
const FILE: &str = "mcp-servers.json";
/// Where they were kept while only pages used them, read until the list is
/// next saved.
const PAGE_CONNECTORS: &str = "page-connectors.json";
/// The names Silt's own servers have in an agent's configuration.
const RESERVED: &[&str] = &[silt_agents::SILT_SERVER, silt_agents::COMPUTER_SERVER];
/// How long a server stays up unused.
const IDLE: Duration = Duration::from_secs(5 * 60);
/// The most a tool's result may be, as JSON.
pub(crate) const RESULT_BYTES: usize = 1 << 20;

/// An MCP server the person set up on this machine.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpServer {
    /// What agents see its tools under, as `mcp__<name>__<tool>`.
    pub name: String,
    /// A stdio server's program, with `args`.
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    /// A Streamable HTTP server's address.
    #[serde(default)]
    pub url: Option<String>,
    /// Headers sent to an HTTP server, each from the environment variable
    /// it names, so no secret is kept in the file.
    #[serde(default)]
    pub header_env: BTreeMap<String, String>,
    /// Headers sent to an HTTP server whose values this machine's keyring
    /// keeps, set in Settings; the file names them only.
    #[serde(default)]
    pub header_secret: Vec<String>,
    /// The environment variables a stdio server gets beyond the few every
    /// program needs ([`BASE_ENV`]), by name; nothing else of the daemon's
    /// environment reaches it.
    #[serde(default)]
    pub pass_env: Vec<String>,
    /// The tools pages may call, by name; every one is off until ticked.
    #[serde(default, alias = "tools")]
    pub pages: BTreeMap<String, bool>,
    /// The workspaces whose agents get its tools, by id, or `*` for every
    /// one; none until the person picks.
    #[serde(default)]
    pub workspaces: Vec<String>,
    /// Require an explicit choice in each thread within those workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub off_by_default: Option<bool>,
    /// What an agent's call of each tool does, by name. A tool not named is
    /// allowed when the server marks it as only reading, and asked
    /// otherwise: its annotations set the default, never more.
    #[serde(default)]
    pub rules: BTreeMap<String, silt_plugin::Rule>,
    /// A remote server Silt signs in to with OAuth; its tokens are in this
    /// machine's keyring, never here (ADR 0224).
    #[serde(default)]
    pub oauth: Option<OAuthSetup>,
    /// A local server runs in a sandbox of its own, reaching only `hosts`,
    /// rather than as the person.
    #[serde(default)]
    pub sandboxed: bool,
    /// The hosts a sandboxed local server reaches, through the gateway.
    #[serde(default)]
    pub hosts: Vec<String>,
}

/// How Silt signs in to a server with OAuth.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct OAuthSetup {
    /// A client ID the service gave the person, for an authorization server
    /// that takes neither Silt's client document nor registering one.
    #[serde(default)]
    pub client_id: Option<String>,
}

/// Whether Silt holds a sign-in a server needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ServerSignIn {
    /// It needs none, or a header kept in the keyring.
    NotNeeded,
    SignedIn {
        /// Who it's signed in as, when the server says.
        account: Option<String>,
        refreshed_ms: Option<i64>,
    },
    /// Never signed in on this machine.
    Needed,
    /// The sign-in stopped working, such as a refresh the server refused.
    Expired { why: String },
}

/// A server as Settings shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpServerView {
    pub server: McpServer,
    pub sign_in: ServerSignIn,
    /// Silt can't run it here, such as a sandboxed one where Silt has no sandbox.
    pub unavailable: Option<String>,
    /// How many tools it listed last, while the daemon has run; listing
    /// them starts it, so this view never does.
    #[serde(default)]
    pub tools: Option<usize>,
    /// When it listed them.
    #[serde(default)]
    pub listed_ms: Option<i64>,
}

/// What a server needs, found by asking it before it's added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "needs", rename_all = "snake_case")]
pub enum ProbeNeeds {
    /// It answered: nothing to give it.
    Nothing,
    /// A token, sent as a header.
    Token,
    /// Signing in with OAuth at `issuer`, asking for `scopes`.
    OAuth { issuer: String, scopes: Vec<String> },
}

/// What asking a URL or a command found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Probe {
    /// A remote server, by URL, rather than a local one by its command.
    pub remote: bool,
    /// A name to offer for it, from its host or its program.
    pub name: String,
    pub needs: ProbeNeeds,
    /// Why it couldn't be asked, with what to do.
    pub error: Option<String>,
}

/// A server found in an agent CLI's own configuration, to set up in Silt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Importable {
    /// As it would be set up: its secrets left where they are.
    pub server: McpServer,
    /// The agent whose configuration names it, such as `Antigravity`.
    pub agent: String,
    /// The file it's in.
    pub path: String,
    /// A server by that name is set up here already.
    pub already: bool,
}

/// An agent's proposal of a server for the person to decide (ADR 0224).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct McpProposal {
    pub id: u64,
    pub thread: String,
    /// The agent that proposed it, as the person knows it.
    pub agent: String,
    /// The workspace it would be on in: the thread's.
    pub workspace: String,
    pub server: McpServer,
    pub why: String,
    pub needs: ProbeNeeds,
    pub state: ProposalState,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProposalState {
    Asking,
    /// The person chose to add it and is signing in.
    SigningIn,
    Added,
    Declined,
    Failed {
        why: String,
    },
}

/// A server a thread's agent used that isn't set up on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct MissingServer {
    pub name: String,
    /// How it was set up where it was used, when the thread says.
    pub target: Option<String>,
}

impl McpServer {
    /// Whether agents in `workspace` get its tools.
    pub fn on_in(&self, workspace: &str) -> bool {
        self.workspaces.iter().any(|on| on == workspace || on == "*")
    }

    /// What an agent's call of `tool` does.
    pub fn rule_for(&self, tool: &str, read_only: bool) -> silt_plugin::Rule {
        self.rules.get(tool).copied().unwrap_or(if read_only { silt_plugin::Rule::Allow } else { silt_plugin::Rule::Ask })
    }

    /// What its running client is known by: everything that decides how it
    /// starts.
    fn launch_key(&self) -> String {
        serde_json::json!([
            self.name,
            self.command,
            self.args,
            self.url,
            self.header_env,
            self.header_secret,
            self.pass_env,
            self.oauth,
            self.sandboxed,
            self.hosts
        ])
        .to_string()
    }

    /// Where it is: its URL, or its command line.
    pub fn target(&self) -> String {
        self.url.clone().unwrap_or_else(|| {
            std::iter::once(self.command.clone().unwrap_or_default())
                .chain(self.args.iter().cloned())
                .collect::<Vec<_>>()
                .join(" ")
        })
    }
}

/// Why Silt can't run `server` on this machine, if it can't.
pub fn unavailable(server: &McpServer) -> Option<String> {
    crate::mcp_sandbox::unavailable(server, crate::mcp_sandbox::no_sandbox().as_deref())
}

/// Whether `name` can name a server in an agent's configuration: every
/// agent CLI takes these, and Silt's own names stay Silt's.
pub fn agent_name_ok(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        && !RESERVED.contains(&name)
}

/// A server's tool, as Settings, pages and agents see it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ConnectorTool {
    pub name: String,
    pub description: Option<String>,
    /// The server marks it as only reading; anything else is an action the
    /// viewer confirms each time.
    pub read_only: bool,
    #[cfg_attr(test, ts(type = "unknown"))]
    pub input_schema: serde_json::Value,
}

/// The servers set up on this machine.
pub fn servers(data_dir: &Path) -> Vec<McpServer> {
    let read = |file: &str| read_capped(&data_dir.join(file), 1 << 20).and_then(|json| serde_json::from_str(&json).ok());
    read(FILE).or_else(|| read(PAGE_CONNECTORS)).unwrap_or_default()
}

/// The names of the servers whose tools agents in `workspace` get: on in
/// it, and allowed by the rules in effect there, an org's with its own.
pub fn on_in(data_dir: &Path, workspace: &str, policy: Option<&silt_workspace::Policy>) -> Vec<String> {
    selected(data_dir, workspace, policy, &BTreeMap::new())
}

fn choice_file(data_dir: &Path, thread: &str) -> Result<PathBuf, CoreError> {
    if thread.is_empty() || !thread.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(CoreError::Invalid(format!("no thread {thread}")));
    }
    Ok(data_dir.join("thread-mcp").join(format!("{thread}.json")))
}

pub(crate) fn choices(data_dir: &Path, thread: &str) -> Result<BTreeMap<String, bool>, CoreError> {
    match std::fs::read(choice_file(data_dir, thread)?) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| CoreError::Invalid(error.to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn save_choices(data_dir: &Path, thread: &str, choices: &BTreeMap<String, bool>) -> Result<(), CoreError> {
    let path = choice_file(data_dir, thread)?;
    std::fs::create_dir_all(data_dir.join("thread-mcp"))?;
    let bytes = serde_json::to_vec(choices).map_err(|error| CoreError::Invalid(error.to_string()))?;
    write_atomically(&path, &bytes)
}

/// A thread can only choose among servers its workspace permits.
pub fn for_thread(
    data_dir: &Path,
    thread: &str,
    workspace: &str,
    policy: Option<&silt_workspace::Policy>,
) -> Result<Vec<String>, CoreError> {
    Ok(selected(data_dir, workspace, policy, &choices(data_dir, thread)?))
}

fn selected(
    data_dir: &Path,
    workspace: &str,
    policy: Option<&silt_workspace::Policy>,
    choices: &BTreeMap<String, bool>,
) -> Vec<String> {
    let allowed = |name: &str| policy.and_then(|policy| policy.connectors.as_ref()).is_none_or(|only| only.contains(name));
    servers(data_dir)
        .into_iter()
        .filter(|server| server.on_in(workspace) && agent_name_ok(&server.name) && allowed(&server.name))
        .filter(|server| choices.get(&server.name).copied().unwrap_or(server.off_by_default != Some(true)))
        .map(|server| server.name)
        .collect()
}

pub fn set_servers(data_dir: &Path, list: &[McpServer]) -> Result<(), CoreError> {
    let mut names = std::collections::HashSet::new();
    for server in list {
        let name_ok = (1..=64).contains(&server.name.len())
            && server.name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'));
        if !name_ok || !names.insert(server.name.as_str()) {
            return Err(CoreError::Invalid(format!("server names are unique, 1 to 64 letters and digits: {}", server.name)));
        }
        if !server.workspaces.is_empty() && !agent_name_ok(&server.name) {
            return Err(CoreError::Invalid(format!(
                "{}: a server agents use is named with letters, digits, - and _ only, and not {}",
                server.name,
                RESERVED.join(" or ")
            )));
        }
        if server.command.is_some() == server.url.is_some() {
            return Err(CoreError::Invalid(format!("{}: give a command or a URL", server.name)));
        }
        if server.url.as_deref().is_some_and(|url| !(url.starts_with("https://") || url.starts_with("http://"))) {
            return Err(CoreError::Invalid(format!("{}: an HTTP server's URL starts with https://", server.name)));
        }
    }
    let json = serde_json::to_vec_pretty(list).map_err(|error| CoreError::Invalid(error.to_string()))?;
    write_atomically(&data_dir.join(FILE), &json)?;
    let _ = std::fs::remove_file(data_dir.join(PAGE_CONNECTORS));
    Ok(())
}

/// Changes server `name` with `change`, and keeps the list.
pub fn update(data_dir: &Path, name: &str, change: impl FnOnce(&mut McpServer)) -> Result<McpServer, CoreError> {
    let mut list = servers(data_dir);
    let server =
        list.iter_mut().find(|server| server.name == name).ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))?;
    change(server);
    let changed = server.clone();
    set_servers(data_dir, &list)?;
    Ok(changed)
}

/// The name a connector's header's secret has in the keyring.
pub(crate) fn secret_name(connector: &str, header: &str) -> String {
    format!("page-connector/{connector}/{}", header.to_ascii_lowercase())
}

/// An HTTP connector's headers: each from the environment variable it
/// names, or from the keyring.
fn header_values(
    connector: &McpServer,
    env: impl Fn(&str) -> Option<String>,
    secret: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Vec<(String, String)>, String> {
    let mut values = Vec::new();
    for (header, variable) in &connector.header_env {
        values.push((header.clone(), env(variable).ok_or_else(|| format!("{variable} isn't set, which {header} comes from"))?));
    }
    for header in &connector.header_secret {
        let kept = secret(&secret_name(&connector.name, header))?;
        let name = &connector.name;
        let value = kept.ok_or_else(|| {
            format!("{name}'s {header} isn't in this computer's keyring; keep it with `silt mcp-server secret {name} {header}`")
        })?;
        values.push((header.clone(), value));
    }
    Ok(values)
}

/// Keeps `value` in the keyring as `name`'s `header`, or forgets it, and
/// names the header in the connector's settings, or stops naming it.
pub fn set_connector_secret(data_dir: &Path, name: &str, header: &str, value: Option<&str>) -> Result<(), CoreError> {
    let mut list = servers(data_dir);
    let connector = list
        .iter_mut()
        .find(|connector| connector.name == name)
        .ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))?;
    if connector.url.is_none() {
        return Err(CoreError::Invalid(format!("{name} isn't an HTTP server; its program gets the variables it names")));
    }
    if reqwest::header::HeaderName::from_bytes(header.as_bytes()).is_err() {
        return Err(CoreError::Invalid(format!("{header} isn't a header's name")));
    }
    if value
        .is_some_and(|value| value.is_empty() || value.len() > 8 * 1024 || reqwest::header::HeaderValue::from_str(value).is_err())
    {
        return Err(CoreError::Invalid("a header's value is 1 to 8 KiB of text".into()));
    }
    silt_os::set_secret(&secret_name(name, header), value).map_err(CoreError::Invalid)?;
    connector.header_secret.retain(|kept| !kept.eq_ignore_ascii_case(header));
    if value.is_some() {
        connector.header_secret.push(header.to_owned());
    }
    set_servers(data_dir, &list)
}

/// How long a connector has to start, and a call to answer.
const START_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
const CALL_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// What every stdio connector gets of the daemon's environment: where
/// programs and the person's files are, the locale, and Silt's own home,
/// which `silt mcp` needs; never the daemon's tokens or keys.
const BASE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "TERM",
    "TMPDIR",
    "TMP",
    "TEMP",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "SILT_HOME",
    "SystemRoot",
    "SystemDrive",
    "windir",
    "ComSpec",
    "PATHEXT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
];

/// How long a call's whole result waits for the agent that made it, once
/// the call ended while the agent waited on the person.
const RESULT_FOR: Duration = Duration::from_secs(10 * 60);

/// The running clients, by server, each with when it was last used; the
/// tools each listed last; the results calls ended with, by call, for the
/// agent's proxy to pick up; and the sign-ins servers take.
pub(crate) struct Clients {
    /// Silt's data, where sandboxed servers keep their folders.
    data_dir: PathBuf,
    running: Mutex<HashMap<String, (Arc<Client>, Instant)>>,
    listed: Mutex<HashMap<String, (Instant, Vec<ConnectorTool>)>>,
    // Beside `listed`, so Settings' list reads them without waiting on a
    // server being listed.
    counts: std::sync::Mutex<HashMap<String, Listed>>,
    // The results' map is held only to put and take, never across an await.
    results: std::sync::Mutex<HashMap<i64, (Instant, serde_json::Value)>>,
    pub(crate) oauth: Arc<crate::mcp_oauth::OAuth>,
}

/// How many tools a server listed, and when.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Listed {
    pub tools: usize,
    pub at_ms: i64,
}

/// A running connection to one MCP server.
pub(crate) type Client = RunningService<RoleClient, ()>;

impl Clients {
    pub(crate) fn new(data_dir: &Path, oauth: crate::mcp_oauth::OAuth) -> Self {
        Self {
            data_dir: data_dir.to_owned(),
            running: Mutex::default(),
            listed: Mutex::default(),
            counts: std::sync::Mutex::default(),
            results: std::sync::Mutex::default(),
            oauth: Arc::new(oauth),
        }
    }

    /// Ends `connector`'s client, so the next call starts it again.
    pub(crate) async fn forget(&self, connector: &McpServer) {
        self.running.lock().await.remove(&connector.launch_key());
    }

    /// `failed` as the agent or the person should read it: a server that
    /// needs signing in says so, and starts again once it's signed in to.
    async fn explained<T>(&self, connector: &McpServer, failed: Result<T, String>) -> Result<T, String> {
        let error = match failed {
            Ok(done) => return Ok(done),
            Err(error) => error,
        };
        match self.oauth.signed_out(connector) {
            Some(why) => {
                self.forget(connector).await;
                Err(why)
            }
            None => Err(error),
        }
    }

    /// The connector's client, started if it isn't running; idle ones end.
    /// The lock is held only to look and to keep: a connector slow to
    /// start doesn't hold up every other page's calls.
    async fn client(&self, connector: &McpServer) -> Result<Arc<Client>, String> {
        // Keyed by how it starts, so a server whose command or URL changed
        // starts again, and the old one ends once idle.
        let key = connector.launch_key();
        {
            let mut running = self.running.lock().await;
            let now = Instant::now();
            running.retain(|_, (_, used)| now.duration_since(*used) < IDLE);
            if let Some((client, used)) = running.get_mut(&key) {
                *used = now;
                return Ok(Arc::clone(client));
            }
        }
        let started = tokio::time::timeout(START_LIMIT, start(&self.data_dir, connector, &self.oauth))
            .await
            .map_err(|_| format!("{} didn't start within {} seconds", connector.name, START_LIMIT.as_secs()))??;
        let mut running = self.running.lock().await;
        let (client, _) = running.entry(key).or_insert_with(|| (Arc::new(started), Instant::now()));
        Ok(Arc::clone(client))
    }

    /// Whether server `name` marked `tool` as only reading when it last
    /// listed its tools; `None` when it never listed one by that name.
    pub(crate) async fn read_only(&self, name: &str, tool: &str) -> Option<bool> {
        let listed = self.listed.lock().await;
        let (_, tools) = listed.get(name)?;
        tools.iter().find(|candidate| candidate.name == tool).map(|found| found.read_only)
    }

    /// Keeps the whole result of call `id`, for the agent waiting on it.
    pub(crate) fn keep_result(&self, id: i64, result: serde_json::Value) {
        let mut results = self.results.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        results.retain(|_, (at, _)| at.elapsed() < RESULT_FOR);
        results.insert(id, (Instant::now(), result));
    }

    /// The whole result call `id` ended with, once.
    pub(crate) fn take_result(&self, id: i64) -> Option<serde_json::Value> {
        let mut results = self.results.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        results.remove(&id).map(|(_, result)| result)
    }

    pub(crate) async fn tools(&self, connector: &McpServer) -> Result<Vec<ConnectorTool>, String> {
        let listed = self.list_tools(connector).await;
        self.explained(connector, listed).await
    }

    async fn list_tools(&self, connector: &McpServer) -> Result<Vec<ConnectorTool>, String> {
        let client = self.client(connector).await?;
        let tools = tokio::time::timeout(CALL_LIMIT, client.list_all_tools())
            .await
            .map_err(|_| format!("{} didn't list its tools in time", connector.name))?
            .map_err(|error| error.to_string())?;
        let tools: Vec<ConnectorTool> = tools
            .into_iter()
            .map(|tool| ConnectorTool {
                read_only: tool.annotations.as_ref().and_then(|annotations| annotations.read_only_hint).unwrap_or(false),
                name: tool.name.to_string(),
                description: tool.description.map(|text| text.to_string()),
                input_schema: serde_json::Value::Object((*tool.input_schema).clone()),
            })
            .collect();
        self.listed.lock().await.insert(connector.name.clone(), (Instant::now(), tools.clone()));
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(connector.name.clone(), Listed { tools: tools.len(), at_ms: crate::core::now_ms() });
        Ok(tools)
    }

    /// How many tools server `name` listed last, and when; `None` while
    /// it hasn't listed them since the daemon started.
    pub(crate) fn listed(&self, name: &str) -> Option<Listed> {
        self.counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name).copied()
    }

    pub(crate) async fn call(
        &self,
        connector: &McpServer,
        tool: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let called = self.call_tool(connector, tool, input).await;
        self.explained(connector, called).await
    }

    async fn call_tool(&self, connector: &McpServer, tool: &str, input: serde_json::Value) -> Result<serde_json::Value, String> {
        let client = self.client(connector).await?;
        let arguments = match input {
            serde_json::Value::Object(object) => Some(object),
            serde_json::Value::Null => None,
            _ => return Err("a tool's input is an object".into()),
        };
        let mut params = CallToolRequestParams::new(tool.to_owned());
        if let Some(arguments) = arguments {
            params = params.with_arguments(arguments);
        }
        let result = tokio::time::timeout(CALL_LIMIT, client.call_tool(params))
            .await
            .map_err(|_| format!("{tool} didn't answer within {} seconds", CALL_LIMIT.as_secs()))?
            .map_err(|error| error.to_string())?;
        let value = serde_json::to_value(&result).map_err(|error| error.to_string())?;
        if value.to_string().len() > RESULT_BYTES {
            return Err(format!("the tool's result is over {} MiB", RESULT_BYTES >> 20));
        }
        Ok(value)
    }
}

async fn start(data_dir: &Path, connector: &McpServer, oauth: &Arc<crate::mcp_oauth::OAuth>) -> Result<Client, String> {
    if let Some(program) = &connector.command {
        if connector.sandboxed {
            let transport = crate::mcp_sandbox::start(data_dir, connector, program)?;
            return ().serve(transport).await.map_err(|error| error.to_string());
        }
        // On Windows `npx` and its kind are `.cmd` files, which a bare name misses.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let found = silt_os::find_program(program, &path).unwrap_or_else(|| program.into());
        let mut command = tokio::process::Command::new(found);
        command.args(&connector.args).stderr(std::process::Stdio::null()).kill_on_drop(true).env_clear();
        for name in BASE_ENV.iter().copied().chain(connector.pass_env.iter().map(String::as_str)) {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        silt_os::own_group(&mut command);
        let transport =
            rmcp::transport::TokioChildProcess::new(command).map_err(|error| format!("couldn't start {program}: {error}"))?;
        return ().serve(transport).await.map_err(|error| error.to_string());
    }
    let url = connector.url.clone().ok_or("the connector has no command or URL")?;
    let mut headers = reqwest::header::HeaderMap::new();
    let values = header_values(connector, |variable| std::env::var(variable).ok(), silt_os::secret)?;
    for (header, value) in values {
        let name = reqwest::header::HeaderName::from_bytes(header.as_bytes()).map_err(|error| error.to_string())?;
        let value = reqwest::header::HeaderValue::from_str(&value).map_err(|error| error.to_string())?;
        headers.insert(name, value);
    }
    let http = reqwest::Client::builder().default_headers(headers).build().map_err(|error| error.to_string())?;
    let config = rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig::with_uri(url);
    if connector.oauth.is_some() {
        return crate::mcp_oauth::serve(http, config, connector, Arc::clone(oauth)).await;
    }
    let transport = rmcp::transport::StreamableHttpClientTransport::with_client(http, config);
    ().serve(transport).await.map_err(|error| error.to_string())
}

/// Whether a page's `mcp` declaration names `server`'s `tool`.
pub(crate) fn declared(config: &serde_json::Value, server: &str, tool: &str) -> bool {
    config.get("servers").and_then(serde_json::Value::as_array).is_some_and(|servers| {
        servers.iter().any(|entry| {
            entry.get("server").and_then(serde_json::Value::as_str) == Some(server)
                && entry
                    .get("tools")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|tools| tools.iter().any(|named| named.as_str() == Some(tool)))
        })
    })
}

/// What a page asks of a connector's tool (ADR 0080).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum McpAsk {
    /// The tool's description, and whether it only reads.
    Describe { server: String, tool: String },
    Call {
        server: String,
        tool: String,
        #[serde(default)]
        input: serde_json::Value,
    },
}

/// How an agent's configuration starts server `name`'s proxy for a run:
/// `silt mcp --server`, which the run's token scopes to its workspace.
pub fn proxy_args(name: &str, token: &str) -> Vec<String> {
    vec!["mcp".into(), "--server".into(), name.into(), "--token".into(), token.into()]
}

impl Core {
    /// The servers whose tools agents in `workspace` get: on in it, and
    /// not refused by its rules or its org's.
    pub(crate) fn agent_servers(
        &self,
        thread: silt_types::ThreadId,
        workspace: &silt_workspace::Workspace,
    ) -> Result<Vec<String>, CoreError> {
        for_thread(&self.data_dir, &thread.to_string(), workspace.id.as_str(), Some(&self.effective_policy(workspace)))
    }

    /// Server `name`, when agents in `workspace` may reach it.
    pub(crate) fn agent_server(&self, thread: silt_types::ThreadId, workspace: &str, name: &str) -> Result<McpServer, CoreError> {
        let id = silt_workspace::WorkspaceId::new(workspace).map_err(|error| CoreError::Invalid(error.to_string()))?;
        let workspace = self.workspaces().get(&id).cloned().ok_or_else(|| CoreError::Invalid(format!("no workspace {id}")))?;
        if !self.agent_servers(thread, &workspace)?.iter().any(|on| on == name) {
            return Err(CoreError::Invalid(format!("the MCP server {name} isn't on in this thread")));
        }
        servers(&self.data_dir)
            .into_iter()
            .find(|server| server.name == name)
            .ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))
    }

    /// Answers a page's `mcp` call on this machine, off the event loop.
    pub(crate) fn page_mcp(
        &self,
        thread: &str,
        artifact: &str,
        asked: McpAsk,
    ) -> Result<impl Future<Output = Result<serde_json::Value, CoreError>> + Send + 'static, CoreError> {
        let (server, tool) = match &asked {
            McpAsk::Describe { server, tool } | McpAsk::Call { server, tool, .. } => (server.clone(), tool.clone()),
        };
        let connector = self.page_connector(thread, artifact, &server, &tool)?;
        let clients = Arc::clone(&self.mcp_clients);
        Ok(async move {
            match asked {
                McpAsk::Describe { .. } => {
                    let tools = clients.tools(&connector).await.map_err(CoreError::Invalid)?;
                    let found = tools.into_iter().find(|candidate| candidate.name == tool);
                    let found = found.ok_or_else(|| CoreError::Invalid(format!("{server} has no tool {tool}")))?;
                    Ok(serde_json::to_value(found).unwrap_or_default())
                }
                McpAsk::Call { input, .. } => clients.call(&connector, &tool, input).await.map_err(CoreError::Invalid),
            }
        })
    }

    /// A connector's tools, for Settings to tick.
    pub(crate) fn connector_tools(
        &self,
        name: &str,
    ) -> Result<impl Future<Output = Result<Vec<ConnectorTool>, CoreError>> + Send + 'static, CoreError> {
        let connector = servers(&self.data_dir)
            .into_iter()
            .find(|connector| connector.name == name)
            .ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))?;
        let clients = Arc::clone(&self.mcp_clients);
        Ok(async move { clients.tools(&connector).await.map_err(CoreError::Invalid) })
    }

    /// Adds the servers agent CLIs list that aren't here yet, every tool off.
    pub(crate) fn import_page_connectors(&self) -> Result<Vec<McpServer>, CoreError> {
        let mut list = servers(&self.data_dir);
        for imported in self.mcp_importable()? {
            if !list.iter().any(|connector| connector.name == imported.server.name) {
                list.push(imported.server);
            }
        }
        set_servers(&self.data_dir, &list)?;
        Ok(list)
    }

    /// The connector a page may call `tool` of: declared by the version,
    /// set up here, and ticked for pages.
    pub(crate) fn page_connector(&self, thread: &str, artifact: &str, server: &str, tool: &str) -> Result<McpServer, CoreError> {
        let thread = self.find_thread(thread)?;
        let id: silt_types::ArtifactId =
            artifact.parse().map_err(|_| CoreError::Invalid(format!("{artifact} isn't an artifact id")))?;
        // The thread's workspace, and its org, may name the connectors its pages call.
        if let Some(family) = self.threads.get(&thread).map(|record| record.family) {
            let workspace = self.family_workspace(family);
            self.rules(&workspace)
                .check_connector(server)
                .map_err(|refusal| CoreError::Invalid(format!("not_granted: {refusal}")))?;
        }
        let config = self.declared(thread, id, "mcp")?;
        if !declared(&config, server, tool) {
            return Err(CoreError::Invalid(format!("not_granted: the page doesn't declare {server}'s {tool}")));
        }
        servers(&self.data_dir)
            .into_iter()
            .find(|connector| connector.name == server && connector.pages.get(tool) == Some(&true))
            .ok_or_else(|| {
                CoreError::Invalid(format!("not_granted: {server}'s {tool} isn't a page connector's tool ticked here"))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connectors_headers_come_from_its_variables_or_the_keyring() {
        let connector = McpServer {
            name: "tracker".into(),
            url: Some("https://tracker.example/mcp".into()),
            header_env: BTreeMap::from([("X-Team".to_owned(), "TRACKER_TEAM".to_owned())]),
            header_secret: vec!["Authorization".into()],
            ..McpServer::default()
        };
        let env = |variable: &str| (variable == "TRACKER_TEAM").then(|| "web".to_owned());
        let kept = |name: &str| Ok((name == "page-connector/tracker/authorization").then(|| "Bearer t".to_owned()));
        assert_eq!(
            header_values(&connector, env, kept).expect("both"),
            [("X-Team".to_owned(), "web".to_owned()), ("Authorization".to_owned(), "Bearer t".to_owned())]
        );
        let missing = header_values(&connector, env, |_| Ok(None)).expect_err("not kept");
        assert!(missing.contains("isn't in this computer's keyring"), "{missing}");
    }

    #[test]
    fn agents_get_the_servers_on_in_their_workspace_that_its_rules_allow() {
        let dir = tempfile::tempdir().expect("dir");
        let server = |name: &str, workspaces: &[&str]| McpServer {
            name: name.into(),
            url: Some(format!("https://{name}.example/mcp")),
            workspaces: workspaces.iter().map(|&workspace| workspace.to_owned()).collect(),
            ..McpServer::default()
        };
        let list = [
            server("elevenlabs", &["personal"]),
            server("linear", &["work"]),
            server("blender", &["*"]),
            server("pages only", &[]),
        ];
        set_servers(dir.path(), &list).expect("kept");
        assert_eq!(on_in(dir.path(), "personal", None), ["elevenlabs", "blender"]);
        assert_eq!(on_in(dir.path(), "work", None), ["linear", "blender"]);
        let org = silt_workspace::Policy { connectors: Some(["linear".to_owned()].into()), ..silt_workspace::Policy::default() };
        assert_eq!(on_in(dir.path(), "work", Some(&org)), ["linear"], "an org's list of servers holds for agents too");

        let refused = set_servers(dir.path(), &[server("pages only", &["personal"])]).expect_err("a name agents can't take");
        assert!(refused.to_string().contains("letters, digits, - and _"), "{refused}");
        assert!(set_servers(dir.path(), &[server("silt", &["personal"])]).is_err(), "Silt's own server's name stays Silt's");
    }

    #[test]
    fn thread_choices_override_defaults_within_workspace_rules() {
        let dir = tempfile::tempdir().expect("dir");
        let data = dir.path();
        let server = |name: &str, off_by_default| McpServer {
            name: name.into(),
            url: Some(format!("https://{name}.example/mcp")),
            workspaces: vec!["personal".into()],
            off_by_default,
            ..McpServer::default()
        };
        set_servers(data, &[server("docs", None), server("orca", Some(true))]).expect("servers");
        let overrides = BTreeMap::from([("docs".into(), false), ("orca".into(), true)]);
        save_choices(data, "print", &overrides).expect("save");
        assert_eq!(for_thread(data, "print", "personal", None).expect("print"), ["orca"]);
        assert_eq!(for_thread(data, "other", "personal", None).expect("other"), ["docs"]);
        assert!(for_thread(data, "print", "work", None).expect("work").is_empty());
        let org = silt_workspace::Policy { connectors: Some(Default::default()), ..Default::default() };
        assert!(for_thread(data, "print", "personal", Some(&org)).expect("org").is_empty());
        save_choices(data, "print", &BTreeMap::new()).expect("reset");
        assert_eq!(for_thread(data, "print", "personal", None).expect("defaults"), ["docs"]);
    }

    #[test]
    fn a_tools_rule_is_the_persons_else_allowed_only_when_it_reads() {
        let mut server = McpServer::default();
        assert_eq!(server.rule_for("get_usage", true), silt_plugin::Rule::Allow);
        assert_eq!(server.rule_for("generate", false), silt_plugin::Rule::Ask);
        server.rules.insert("get_usage".into(), silt_plugin::Rule::Never);
        server.rules.insert("generate".into(), silt_plugin::Rule::Allow);
        assert_eq!(server.rule_for("get_usage", true), silt_plugin::Rule::Never);
        assert_eq!(server.rule_for("generate", false), silt_plugin::Rule::Allow);
    }

    #[test]
    fn page_connectors_become_servers_with_their_ticks_for_pages() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(
            dir.path().join(PAGE_CONNECTORS),
            r#"[{"name": "tracker", "url": "https://t.example/mcp", "tools": {"list": true}}]"#,
        )
        .expect("write");
        let read = servers(dir.path());
        assert_eq!((read[0].pages.get("list"), read[0].workspaces.len()), (Some(&true), 0), "pages keep theirs; agents get none");
        set_servers(dir.path(), &read).expect("kept");
        assert!(!dir.path().join(PAGE_CONNECTORS).exists(), "kept under its new name");
        assert_eq!(servers(dir.path()), read);
    }

    #[test]
    fn a_page_reaches_only_tools_it_declares() {
        let config = serde_json::json!({"servers": [{"server": "tracker", "tools": ["list_issues"]}]});
        assert!(declared(&config, "tracker", "list_issues"));
        assert!(!declared(&config, "tracker", "close_issue"));
        assert!(!declared(&config, "other", "list_issues"));
        assert!(!declared(&serde_json::json!({"servers": [{"server": "tracker", "tools": []}]}), "tracker", "list_issues"));
    }

    #[test]
    fn connectors_are_checked_and_claude_codes_are_imported_with_every_tool_off() {
        let dir = tempfile::tempdir().expect("dir");
        let stdio = McpServer { name: "tracker".into(), command: Some("tracker-mcp".into()), ..McpServer::default() };
        assert!(set_servers(dir.path(), &[stdio.clone(), stdio.clone()]).is_err(), "names are unique");
        assert!(set_servers(dir.path(), &[McpServer { name: "none".into(), ..McpServer::default() }]).is_err());
        set_servers(dir.path(), std::slice::from_ref(&stdio)).expect("kept");
        assert_eq!(servers(dir.path()), [stdio]);

        let imported = crate::mcp_import::parse(
            silt_agents::McpFormat::McpServers,
            r#"{"mcpServers": {"gh": {"url": "https://api.example.com/mcp", "headers": {"Authorization": "Bearer x"}}, "fs": {"command": "fs-mcp", "args": ["--root", "."], "env": {"FS_TOKEN": "secret"}}}}"#,
        );
        assert_eq!(imported.len(), 2);
        assert!(
            imported.iter().all(|connector| connector.pages.is_empty() && connector.header_env.is_empty()),
            "no secrets, no tools on"
        );
        let fs = imported.iter().find(|connector| connector.name == "fs").expect("fs");
        assert_eq!(fs.pass_env, ["FS_TOKEN"], "the variable's name, never its value");
        assert!(!serde_json::to_string(&imported).expect("json").contains("\"secret\""), "no variable's value");
    }
}

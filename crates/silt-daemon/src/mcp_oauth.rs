//! Signing in to MCP servers with OAuth, run by the daemon (ADR 0224), and
//! asking a URL or a command what it needs before it's added.
//!
//! A sign-in's tokens are one secret in this machine's keyring; what Settings
//! shows of it, never a token, is in `mcp-sign-ins.json`, so listing servers
//! doesn't wait on the keyring.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::stream::BoxStream;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::ServiceExt as _;
use rmcp::model::ClientJsonRpcMessage;
use rmcp::transport::streamable_http_client::{
    AuthRequiredError, SseError, StreamableHttpClient, StreamableHttpClientTransportConfig, StreamableHttpError,
    StreamableHttpPostResponse, StreamableHttpResponseLimits,
};
use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use tokio::sync::broadcast;

use crate::core::{Core, CoreError, now_ms};
use crate::design::{read_capped, write_atomically};
use crate::mcp_servers::{Client, McpServer, OAuthSetup, Probe, ProbeNeeds, ServerSignIn, agent_name_ok, servers};
use crate::protocol::BusEvent;

/// Silt's client ID metadata document, the client ID wherever an
/// authorization server takes one; it allows only loopback redirects.
pub(crate) const CLIENT_DOCUMENT: &str = "https://urcra.github.io/silt/oauth/client.json";
/// How long a sign-in waits for the browser to come back.
const PENDING_FOR: Duration = Duration::from_secs(15 * 60);
/// A token this close to running out is renewed before it's sent.
const RENEW_BEFORE_MS: i64 = 60_000;
const KNOWN_FILE: &str = "mcp-sign-ins.json";
/// Where Settings sends the person to sign in.
const WHERE: &str = "Settings › Plugins › MCP servers";

/// What's known of a server's sign-in, never its tokens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    refreshed_ms: Option<i64>,
    /// Why it stopped working, once it has.
    #[serde(default)]
    expired: Option<String>,
}

fn known(data_dir: &Path) -> BTreeMap<String, Known> {
    read_capped(&data_dir.join(KNOWN_FILE), 1 << 20).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

/// Whether Silt holds the sign-in `server` needs on this machine.
pub fn sign_in_state(data_dir: &Path, server: &McpServer) -> ServerSignIn {
    if server.oauth.is_none() {
        return ServerSignIn::NotNeeded;
    }
    match known(data_dir).remove(&server.name) {
        None => ServerSignIn::Needed,
        Some(Known { expired: Some(why), .. }) => ServerSignIn::Expired { why },
        Some(Known { account, refreshed_ms, .. }) => ServerSignIn::SignedIn { account, refreshed_ms },
    }
}

/// Forgets server `name`'s sign-in on this machine, as when it's removed.
pub fn forget(data_dir: &Path, name: &str) -> Result<(), String> {
    silt_os::set_secret(&secret_name(name), None)?;
    let mut all = known(data_dir);
    if all.remove(name).is_some() {
        let json = serde_json::to_vec_pretty(&all).map_err(|error| error.to_string())?;
        write_atomically(&data_dir.join(KNOWN_FILE), &json).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Server `old` is now called `new`: its sign-in in the keyring, and what
/// Settings shows of it, go with it.
pub fn rename_sign_in(data_dir: &Path, old: &str, new: &str) -> Result<(), String> {
    rename_in(&Keyring, data_dir, old, new)
}

fn rename_in(vault: &dyn Vault, data_dir: &Path, old: &str, new: &str) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    let mut all = known(data_dir);
    // Never signed in to here: the keyring isn't asked, so a machine without
    // one can still rename it.
    let Some(moved) = all.remove(old) else {
        return Ok(());
    };
    if let Some(kept) = vault.read(&secret_name(old))? {
        vault.write(&secret_name(new), Some(&kept))?;
        vault.write(&secret_name(old), None)?;
    }
    all.insert(new.to_owned(), moved);
    let json = serde_json::to_vec_pretty(&all).map_err(|error| error.to_string())?;
    write_atomically(&data_dir.join(KNOWN_FILE), &json).map_err(|error| error.to_string())?;
    Ok(())
}

/// What an agent, or the person, reads when server `name` can't be reached
/// for want of a sign-in.
fn needs_sign_in(name: &str) -> String {
    format!("{name} needs signing in: ask the person to sign in to {name} in Silt ({WHERE})")
}

fn sign_in_again(name: &str, why: &str) -> String {
    format!("{name}'s sign-in stopped working ({why}): ask the person to sign in to {name} again in Silt ({WHERE})")
}

/// A name to offer for `target`: from a URL's host, or a command's program.
fn offered_name(target: &str, remote: bool) -> String {
    let raw = if remote {
        let host = reqwest::Url::parse(target).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default();
        host_name(&host)
    } else {
        program_name(target)
    };
    agent_safe(&raw)
}

/// The name a host is known by: `mcp.linear.app` is `linear`.
fn host_name(host: &str) -> String {
    const SECOND_LEVEL: &[&str] = &["co", "com", "net", "org", "gov", "edu", "ac"];
    if host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok() {
        return String::new();
    }
    let labels: Vec<&str> = host.split('.').filter(|label| !label.is_empty()).collect();
    let mut rest = match labels.len() {
        0 | 1 => &labels[..],
        all => &labels[..all - 1],
    };
    if rest.len() > 1 && rest.last().is_some_and(|label| SECOND_LEVEL.contains(label)) {
        rest = &rest[..rest.len() - 1];
    }
    rest.last().map_or_else(String::new, |label| (*label).to_owned())
}

/// The name a command's server is known by: the program's, or, for a
/// runner such as `uvx` or `npx`, the package's.
fn program_name(command: &str) -> String {
    const RUNNERS: &[&str] = &[
        "npx", "uvx", "bunx", "pnpx", "pipx", "uv", "pnpm", "npm", "yarn", "bun", "deno", "node", "python", "python3", "py",
        "docker", "podman", "go", "java",
    ];
    const SUBCOMMANDS: &[&str] = &["run", "exec", "dlx", "x", "tool"];
    const VALUE_FLAGS: &[&str] = &["-e", "--env", "-v", "--volume", "--from", "--with", "-p", "--package", "--name", "-w"];
    let words: Vec<&str> = command.split_whitespace().collect();
    let Some((program, args)) = words.split_first() else { return String::new() };
    let program = stem(program);
    if !RUNNERS.contains(&program.as_str()) {
        return program;
    }
    let mut args = args.iter();
    while let Some(word) = args.next() {
        if *word == "-m" {
            return args.next().map(|module| stem(module)).unwrap_or_default();
        }
        if word.starts_with('-') {
            if VALUE_FLAGS.contains(word) {
                args.next();
            }
            continue;
        }
        if !SUBCOMMANDS.contains(word) {
            return stem(word);
        }
    }
    program
}

/// A path, package or image as a bare name: `@scope/pkg@1.2` is `pkg`.
fn stem(word: &str) -> String {
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    base.split(['@', ':', '.']).next().unwrap_or(base).to_owned()
}

/// `raw` as a name agents can take, without the `mcp` it says of itself.
fn agent_safe(raw: &str) -> String {
    let mut name: String =
        raw.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    let mut name = name.trim_matches('-').to_owned();
    for prefix in ["mcp-server-", "server-", "mcp-"] {
        if let Some(rest) = name.strip_prefix(prefix).filter(|rest| !rest.is_empty()) {
            name = rest.to_owned();
        }
    }
    for suffix in ["-mcp-server", "-server", "-mcp"] {
        if let Some(rest) = name.strip_suffix(suffix).filter(|rest| !rest.is_empty()) {
            name = rest.to_owned();
        }
    }
    name.truncate(56);
    if name.is_empty() {
        return "server".to_owned();
    }
    if agent_name_ok(&name) { name } else { format!("{name}-server") }
}

/// One parameter of a `WWW-Authenticate` challenge, such as
/// `resource_metadata`.
fn challenge_param(header: &str, key: &str) -> Option<String> {
    let mut rest = header;
    while let Some(at) = rest.find(key) {
        let starts_word = rest[..at].chars().next_back().is_none_or(|before| before == ' ' || before == ',');
        let after = &rest[at + key.len()..];
        if starts_word && let Some(value) = after.trim_start().strip_prefix('=') {
            let value = value.trim_start();
            return Some(match value.strip_prefix('"') {
                Some(quoted) => quoted.split('"').next().unwrap_or_default().to_owned(),
                None => value.split([',', ' ']).next().unwrap_or_default().to_owned(),
            });
        }
        rest = after;
    }
    None
}

/// `url` with `/.well-known/<suffix>` put between its host and its path
/// (RFC 8414, RFC 9728).
fn well_known(url: &str, suffix: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let path = parsed.path().trim_end_matches('/');
    Some(format!("{}/.well-known/{suffix}{path}", parsed.origin().ascii_serialization()))
}

/// Where an endpoint may be: HTTPS, or this machine.
fn secure(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https" || (url.scheme() == "http" && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")))
    })
}

/// A protected resource's metadata (RFC 9728).
#[derive(Debug, Deserialize)]
struct ResourceMetadata {
    #[serde(default)]
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

/// An authorization server's metadata (RFC 8414).
#[derive(Debug, Clone, Deserialize)]
struct ServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    registration_endpoint: Option<String>,
    #[serde(default)]
    client_id_metadata_document_supported: bool,
}

/// What a remote server needs, from its answer to an `initialize`.
#[derive(Debug)]
enum Answer {
    Nothing,
    Token,
    OAuth { metadata: ServerMetadata, scopes: Vec<String> },
}

fn initialize() -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "silt", "version": env!("CARGO_PKG_VERSION")}
        }
    })
}

fn host_of(url: &str) -> String {
    reqwest::Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_else(|| url.to_owned())
}

/// Asks the server at `url` to start an MCP session, and follows its 401 to
/// the authorization server it names.
async fn ask(http: &reqwest::Client, url: &str) -> Result<Answer, String> {
    let host = host_of(url);
    let answered = http
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json, text/event-stream")
        .json(&initialize())
        .send()
        .await
        .map_err(|error| format!("couldn't reach {host} ({error}): check the address, and that this computer is online"))?;
    let status = answered.status();
    if status.is_success() {
        end_session(http, url, answered.headers()).await;
        return Ok(Answer::Nothing);
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Ok(Answer::Token);
    }
    if status != reqwest::StatusCode::UNAUTHORIZED {
        return Err(format!(
            "{host} answered {status} when asked to start an MCP session: check it's the server's MCP address, which often ends in /mcp"
        ));
    }
    let challenge = answered
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let Some(resource) = resource_metadata(http, url, &challenge).await? else { return Ok(Answer::Token) };
    let scopes = match challenge_param(&challenge, "scope") {
        Some(scope) => scope.split_whitespace().map(str::to_owned).collect(),
        None => resource.scopes_supported,
    };
    let issuer = resource
        .authorization_servers
        .into_iter()
        .next()
        .ok_or_else(|| format!("{host} asks for signing in but names no authorization server"))?;
    let metadata = server_metadata(http, &issuer).await?;
    Ok(Answer::OAuth { metadata, scopes })
}

/// Ends the session a probe's `initialize` may have started.
async fn end_session(http: &reqwest::Client, url: &str, headers: &reqwest::header::HeaderMap) {
    if let Some(session) = headers.get("mcp-session-id") {
        let _ = http.delete(url).header("mcp-session-id", session).send().await;
    }
}

/// The protected resource metadata the challenge names, else the one at
/// the server's well-known address; none when it has none.
async fn resource_metadata(http: &reqwest::Client, url: &str, challenge: &str) -> Result<Option<ResourceMetadata>, String> {
    if let Some(named) = challenge_param(challenge, "resource_metadata") {
        if !secure(&named) {
            return Err(format!("{} names its sign-in metadata at {named}, which isn't HTTPS", host_of(url)));
        }
        let read = get_json(http, &named).await.map_err(|error| {
            format!("{} asks for signing in, but its metadata at {named} couldn't be read: {error}", host_of(url))
        })?;
        return Ok(Some(read));
    }
    let origin_only = reqwest::Url::parse(url).ok().map(|parsed| parsed.origin().ascii_serialization());
    for candidate in [
        well_known(url, "oauth-protected-resource"),
        origin_only.and_then(|origin| well_known(&origin, "oauth-protected-resource")),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(read) = get_json(http, &candidate).await {
            return Ok(Some(read));
        }
    }
    Ok(None)
}

async fn get_json<T: serde::de::DeserializeOwned>(http: &reqwest::Client, url: &str) -> Result<T, String> {
    let response =
        http.get(url).header(reqwest::header::ACCEPT, "application/json").send().await.map_err(|error| error.to_string())?;
    if !response.status().is_success() {
        return Err(format!("it answered {}", response.status()));
    }
    response.json().await.map_err(|error| format!("it isn't the JSON expected: {error}"))
}

/// The metadata of the authorization server `issuer`, at RFC 8414's
/// address or OpenID Connect's.
async fn server_metadata(http: &reqwest::Client, issuer: &str) -> Result<ServerMetadata, String> {
    let trimmed = issuer.trim_end_matches('/');
    let candidates = [
        well_known(issuer, "oauth-authorization-server"),
        well_known(issuer, "openid-configuration"),
        Some(format!("{trimmed}/.well-known/openid-configuration")),
    ];
    let mut failed = String::new();
    for candidate in candidates.into_iter().flatten() {
        match get_json::<ServerMetadata>(http, &candidate).await {
            Ok(metadata) => {
                if metadata.issuer.trim_end_matches('/') != trimmed {
                    return Err(format!("{candidate} says it's {}'s metadata, not {issuer}'s", metadata.issuer));
                }
                if ![&metadata.authorization_endpoint, &metadata.token_endpoint]
                    .into_iter()
                    .chain(&metadata.registration_endpoint)
                    .all(|endpoint| secure(endpoint))
                {
                    return Err(format!("{issuer} names an endpoint that isn't HTTPS"));
                }
                return Ok(metadata);
            }
            Err(error) => failed = format!("{candidate}: {error}"),
        }
    }
    Err(format!("couldn't read the sign-in metadata of {issuer} ({failed})"))
}

/// What `target`, a URL or a command line, needs. A command isn't run.
pub(crate) async fn probe(http: &reqwest::Client, target: &str) -> Probe {
    let target = target.trim();
    let remote = target.starts_with("https://") || target.starts_with("http://");
    let name = offered_name(target, remote);
    if !remote {
        return Probe { remote, name, needs: ProbeNeeds::Nothing, error: None };
    }
    match ask(http, target).await {
        Ok(Answer::Nothing) => Probe { remote, name, needs: ProbeNeeds::Nothing, error: None },
        Ok(Answer::Token) => Probe { remote, name, needs: ProbeNeeds::Token, error: None },
        Ok(Answer::OAuth { metadata, scopes }) => {
            Probe { remote, name, needs: ProbeNeeds::OAuth { issuer: metadata.issuer, scopes }, error: None }
        }
        Err(error) => Probe { remote, name, needs: ProbeNeeds::Nothing, error: Some(error) },
    }
}

/// A sign-in, kept as one secret in the keyring. It names the client ID it
/// was made with, which renewing it uses (ADR 0224).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    /// When the access token runs out, in ms since the epoch.
    #[serde(default)]
    expires_at: Option<i64>,
    client_id: String,
    #[serde(default)]
    client_secret: Option<String>,
    token_endpoint: String,
    #[serde(default)]
    resource: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    account: Option<String>,
}

fn secret_name(server: &str) -> String {
    format!("mcp-oauth/{server}")
}

/// A token endpoint's answer (RFC 6749 §5.1).
#[derive(Debug, Deserialize)]
struct Granted {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    id_token: Option<String>,
}

/// A token endpoint's refusal (RFC 6749 §5.2).
#[derive(Debug, Deserialize)]
struct Refusal {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Debug)]
enum TokenError {
    /// The authorization server said no: the grant is no good.
    Refused(String),
    /// It couldn't be asked, or answered something else; trying later may work.
    Failed(String),
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(why) | Self::Failed(why) => formatter.write_str(why),
        }
    }
}

async fn token_request(http: &reqwest::Client, endpoint: &str, form: &[(&str, &str)]) -> Result<Granted, TokenError> {
    let response = http
        .post(endpoint)
        .header(reqwest::header::ACCEPT, "application/json")
        .form(form)
        .send()
        .await
        .map_err(|error| TokenError::Failed(format!("couldn't reach {} ({error})", host_of(endpoint))))?;
    let status = response.status();
    let body = response.bytes().await.map_err(|error| TokenError::Failed(error.to_string()))?;
    if status.is_success() {
        return serde_json::from_slice(&body).map_err(|error| TokenError::Failed(format!("its answer isn't a token: {error}")));
    }
    match serde_json::from_slice::<Refusal>(&body) {
        Ok(refusal) if status.is_client_error() => Err(TokenError::Refused(match refusal.error_description {
            Some(description) => format!("{}: {description}", refusal.error),
            None => refusal.error,
        })),
        _ => Err(TokenError::Failed(format!("{} answered {status}", host_of(endpoint)))),
    }
}

/// Who an OpenID Connect ID token says signed in; shown, never trusted.
fn account_of(id_token: &str) -> Option<String> {
    let claims = URL_SAFE_NO_PAD.decode(id_token.split('.').nth(1)?.trim_end_matches('=')).ok()?;
    let claims: serde_json::Value = serde_json::from_slice(&claims).ok()?;
    ["email", "preferred_username", "name"].iter().find_map(|claim| claims[claim].as_str().map(str::to_owned))
}

fn random_token() -> String {
    format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
}

/// Registers Silt with an authorization server (RFC 7591), coming back to
/// `redirect_uri`: its client ID, and the secret it may give with it.
async fn register(http: &reqwest::Client, endpoint: &str, redirect_uri: &str) -> Result<(String, Option<String>), String> {
    #[derive(Deserialize)]
    struct Registered {
        client_id: String,
        #[serde(default)]
        client_secret: Option<String>,
    }
    let asked = serde_json::json!({
        "client_name": "Silt",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let response = http
        .post(endpoint)
        .json(&asked)
        .send()
        .await
        .map_err(|error| format!("couldn't register Silt at {} ({error})", host_of(endpoint)))?;
    if !response.status().is_success() {
        return Err(format!("{} refused to register Silt: it answered {}", host_of(endpoint), response.status()));
    }
    let registered: Registered = response
        .json()
        .await
        .map_err(|error| format!("{}'s registration isn't what Silt expects: {error}", host_of(endpoint)))?;
    Ok((registered.client_id, registered.client_secret))
}

/// Where a sign-in's secrets are kept: the keyring, or a stand-in in tests.
pub(crate) trait Vault: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>, String>;
    fn write(&self, name: &str, value: Option<&str>) -> Result<(), String>;
}

struct Keyring;

impl Vault for Keyring {
    fn read(&self, name: &str) -> Result<Option<String>, String> {
        silt_os::secret(name)
    }

    fn write(&self, name: &str, value: Option<&str>) -> Result<(), String> {
        silt_os::set_secret(name, value)
    }
}

/// A sign-in sent to the browser, waiting for it to come back.
struct Pending {
    server: String,
    verifier: String,
    redirect_uri: String,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    resource: String,
    scopes: Vec<String>,
    made: Instant,
}

/// The daemon's sign-ins to MCP servers.
pub(crate) struct OAuth {
    data_dir: PathBuf,
    vault: Arc<dyn Vault>,
    pub(crate) http: reqwest::Client,
    bus: broadcast::Sender<BusEvent>,
    /// By the `state` each was sent with.
    pending: std::sync::Mutex<HashMap<String, Pending>>,
    /// The tokens read from the vault, by server; held only to look and keep.
    tokens: std::sync::Mutex<HashMap<String, Tokens>>,
    /// Held while tokens are renewed or replaced: a refresh token the
    /// authorization server replaces on use works only once.
    renewing: tokio::sync::Mutex<()>,
    /// Held to change `mcp-sign-ins.json`.
    known: std::sync::Mutex<()>,
}

fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl OAuth {
    pub(crate) fn new(data_dir: &Path, bus: broadcast::Sender<BusEvent>) -> Self {
        Self::with_vault(data_dir, bus, Arc::new(Keyring))
    }

    pub(crate) fn with_vault(data_dir: &Path, bus: broadcast::Sender<BusEvent>, vault: Arc<dyn Vault>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            data_dir: data_dir.to_owned(),
            vault,
            http,
            bus,
            pending: std::sync::Mutex::default(),
            tokens: std::sync::Mutex::default(),
            renewing: tokio::sync::Mutex::new(()),
            known: std::sync::Mutex::default(),
        }
    }

    /// Why `server` can't be reached for want of a sign-in, if that's why.
    pub(crate) fn signed_out(&self, server: &McpServer) -> Option<String> {
        match sign_in_state(&self.data_dir, server) {
            ServerSignIn::Needed => Some(needs_sign_in(&server.name)),
            ServerSignIn::Expired { why } => Some(sign_in_again(&server.name, &why)),
            ServerSignIn::NotNeeded | ServerSignIn::SignedIn { .. } => None,
        }
    }

    /// Starts signing in to `server`, the browser coming back to the
    /// daemon's web server on `port`: the page to open.
    pub(crate) async fn begin(&self, server: &McpServer, port: u16) -> Result<String, String> {
        let name = &server.name;
        let setup = server.oauth.as_ref().ok_or_else(|| format!("{name} doesn't sign in with OAuth"))?;
        let url =
            server.url.as_deref().ok_or_else(|| format!("{name} isn't a remote server, so there's nothing to sign in to"))?;
        let (metadata, scopes) = match ask(&self.http, url).await? {
            Answer::OAuth { metadata, scopes } => (metadata, scopes),
            Answer::Nothing => return Err(format!("{name} answered without signing in, so it needs none")),
            Answer::Token => {
                return Err(format!(
                    "{name} asks for a token rather than signing in: keep it with `silt mcp-server secret {name} Authorization`"
                ));
            }
        };
        let redirect_uri = format!("http://127.0.0.1:{port}/oauth/callback");
        let (client_id, client_secret) = self.client(&metadata, setup, &redirect_uri).await?;
        let (verifier, state) = (random_token(), random_token());
        let mut authorize = reqwest::Url::parse(&metadata.authorization_endpoint)
            .map_err(|error| format!("{}'s authorization endpoint isn't a URL: {error}", metadata.issuer))?;
        {
            let mut query = authorize.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", &client_id)
                .append_pair("redirect_uri", &redirect_uri)
                .append_pair("code_challenge", &challenge_of(&verifier))
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", &state)
                .append_pair("resource", url);
            if !scopes.is_empty() {
                query.append_pair("scope", &scopes.join(" "));
            }
        }
        let pending = Pending {
            server: name.clone(),
            verifier,
            redirect_uri,
            client_id,
            client_secret,
            token_endpoint: metadata.token_endpoint,
            resource: url.to_owned(),
            scopes,
            made: Instant::now(),
        };
        let mut all = locked(&self.pending);
        all.retain(|_, waiting| waiting.made.elapsed() < PENDING_FOR);
        all.insert(state, pending);
        Ok(authorize.into())
    }

    /// The client Silt signs in as: its client document where the
    /// authorization server takes it, else registered there, else the ID
    /// the person pasted.
    async fn client(
        &self,
        metadata: &ServerMetadata,
        setup: &OAuthSetup,
        redirect_uri: &str,
    ) -> Result<(String, Option<String>), String> {
        if metadata.client_id_metadata_document_supported {
            return Ok((CLIENT_DOCUMENT.to_owned(), None));
        }
        if let Some(endpoint) = &metadata.registration_endpoint {
            return register(&self.http, endpoint, redirect_uri).await;
        }
        if let Some(pasted) = setup.client_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
            return Ok((pasted.to_owned(), None));
        }
        let issuer = &metadata.issuer;
        Err(format!(
            "{issuer} takes neither Silt's client document nor registering Silt: paste the client ID {issuer} gave you for Silt, in {WHERE} or with `silt mcp-server add --oauth --client-id <id>`"
        ))
    }

    /// Finishes the sign-in `state` names with the authorization server's
    /// `code`: the server signed in to.
    pub(crate) async fn finish(&self, state: &str, code: Option<String>, error: Option<String>) -> Result<String, String> {
        let pending = {
            let mut all = locked(&self.pending);
            all.retain(|_, waiting| waiting.made.elapsed() < PENDING_FOR);
            all.remove(state)
        }
        .ok_or("This isn't a sign-in Silt is waiting for, or it started over 15 minutes ago. Start signing in again in Silt.")?;
        let name = pending.server.clone();
        if let Some(error) = error {
            return Err(format!("Signing in to {name} didn't finish: {error}. Try again in Silt."));
        }
        let code = code.ok_or_else(|| format!("{name}'s sign-in came back without a code. Try again in Silt."))?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", pending.redirect_uri.as_str()),
            ("client_id", pending.client_id.as_str()),
            ("code_verifier", pending.verifier.as_str()),
            ("resource", pending.resource.as_str()),
        ];
        if let Some(secret) = &pending.client_secret {
            form.push(("client_secret", secret));
        }
        let _renewing = self.renewing.lock().await;
        let granted = token_request(&self.http, &pending.token_endpoint, &form).await.map_err(|error| {
            format!("{name}'s authorization server didn't give Silt the sign-in ({error}). Try again in Silt.")
        })?;
        let tokens = Tokens {
            account: granted.id_token.as_deref().and_then(account_of),
            access_token: granted.access_token,
            refresh_token: granted.refresh_token,
            expires_at: granted.expires_in.map(|seconds| now_ms().saturating_add(seconds.saturating_mul(1000))),
            client_id: pending.client_id,
            client_secret: pending.client_secret,
            token_endpoint: pending.token_endpoint,
            resource: pending.resource,
            scopes: pending.scopes,
        };
        self.keep(&name, tokens).map_err(|error| format!("Silt couldn't keep {name}'s sign-in: {error}"))?;
        Ok(name)
    }

    fn keep(&self, name: &str, tokens: Tokens) -> Result<(), String> {
        let json = serde_json::to_string(&tokens).map_err(|error| error.to_string())?;
        self.vault.write(&secret_name(name), Some(&json))?;
        let account = tokens.account.clone();
        locked(&self.tokens).insert(name.to_owned(), tokens);
        self.note(name, Some(Known { account, refreshed_ms: Some(now_ms()), expired: None }));
        Ok(())
    }

    /// A token to send server `name` at `resource` now: renewed first when
    /// it's about to run out, or with `renew` whatever its time.
    pub(crate) async fn access(&self, name: &str, resource: &str, renew: bool) -> Result<String, String> {
        let _renewing = self.renewing.lock().await;
        let tokens = self.tokens_of(name, resource)?;
        let left = tokens.expires_at.map(|at| at - now_ms());
        if !renew && left.is_none_or(|left| left > RENEW_BEFORE_MS) {
            return Ok(tokens.access_token);
        }
        let Some(refresh_token) = tokens.refresh_token.clone() else {
            if renew || left.is_some_and(|left| left <= 0) {
                return Err(self.expire(name, "it ran out, with no way to renew it"));
            }
            return Ok(tokens.access_token);
        };
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", tokens.client_id.as_str()),
        ];
        if !tokens.resource.is_empty() {
            form.push(("resource", tokens.resource.as_str()));
        }
        if let Some(secret) = &tokens.client_secret {
            form.push(("client_secret", secret));
        }
        match token_request(&self.http, &tokens.token_endpoint, &form).await {
            Ok(granted) => {
                if !locked(&self.tokens).contains_key(name) {
                    return Err(needs_sign_in(name));
                }
                let renewed = Tokens {
                    access_token: granted.access_token,
                    refresh_token: granted.refresh_token.or(tokens.refresh_token.clone()),
                    expires_at: granted.expires_in.map(|seconds| now_ms().saturating_add(seconds.saturating_mul(1000))),
                    account: granted.id_token.as_deref().and_then(account_of).or(tokens.account.clone()),
                    ..tokens
                };
                let access = renewed.access_token.clone();
                self.keep(name, renewed)?;
                Ok(access)
            }
            Err(TokenError::Refused(why)) => Err(self.expire(name, &format!("renewing it was refused: {why}"))),
            Err(TokenError::Failed(why)) => Err(format!("couldn't renew {name}'s sign-in: {why}")),
        }
    }

    /// Server `name`'s tokens, when they were given for `resource`: a server
    /// whose URL changed, or a new one under an old name, signs in again.
    fn tokens_of(&self, name: &str, resource: &str) -> Result<Tokens, String> {
        let cached = locked(&self.tokens).get(name).cloned();
        if let Some(tokens) = cached.filter(|tokens| tokens.resource == resource) {
            return Ok(tokens);
        }
        let kept = self
            .vault
            .read(&secret_name(name))?
            .and_then(|json| serde_json::from_str::<Tokens>(&json).ok())
            .filter(|tokens| tokens.resource == resource);
        let Some(tokens) = kept else {
            return Err(match known(&self.data_dir).remove(name).and_then(|known| known.expired) {
                Some(why) => sign_in_again(name, &why),
                None => needs_sign_in(name),
            });
        };
        locked(&self.tokens).insert(name.to_owned(), tokens.clone());
        Ok(tokens)
    }

    /// Server `name`'s sign-in stopped working: its tokens are forgotten,
    /// and why is kept for Settings. What the agent reads.
    fn expire(&self, name: &str, why: &str) -> String {
        locked(&self.tokens).remove(name);
        let _ = self.vault.write(&secret_name(name), None);
        let before = known(&self.data_dir).remove(name).unwrap_or_default();
        self.note(name, Some(Known { expired: Some(why.to_owned()), ..before }));
        sign_in_again(name, why)
    }

    /// The server refused even a renewed token.
    pub(crate) async fn give_up(&self, name: &str) {
        let _renewing = self.renewing.lock().await;
        self.expire(name, "the server refused it even after it was renewed");
    }

    /// Forgets server `name`'s sign-in on this machine.
    pub(crate) fn sign_out(&self, name: &str) -> Result<(), String> {
        self.vault.write(&secret_name(name), None)?;
        locked(&self.tokens).remove(name);
        self.note(name, None);
        Ok(())
    }

    fn note(&self, name: &str, now: Option<Known>) {
        {
            let _known = locked(&self.known);
            let mut all = known(&self.data_dir);
            match now {
                Some(now) => all.insert(name.to_owned(), now),
                None => all.remove(name),
            };
            if let Ok(json) = serde_json::to_vec_pretty(&all)
                && let Err(error) = write_atomically(&self.data_dir.join(KNOWN_FILE), &json)
            {
                tracing::warn!(%error, "could not note an MCP server's sign-in");
            }
        }
        let _ = self.bus.send(BusEvent::McpServers);
    }
}

/// Connects to `server` over Streamable HTTP, each request carrying the
/// token Silt holds for it.
pub(crate) async fn serve(
    http: reqwest::Client,
    config: StreamableHttpClientTransportConfig,
    server: &McpServer,
    oauth: Arc<OAuth>,
) -> Result<Client, String> {
    let resource = server.url.as_deref().unwrap_or_default();
    oauth.access(&server.name, resource, false).await?;
    let bearer = Bearer { http, oauth, name: server.name.as_str().into(), resource: resource.into() };
    let transport = rmcp::transport::StreamableHttpClientTransport::with_client(bearer, config);
    ().serve(transport).await.map_err(|error| error.to_string())
}

/// An HTTP client that sends a server the token Silt holds for it,
/// renewing it once when the server refuses it.
#[derive(Clone)]
pub(crate) struct Bearer {
    http: reqwest::Client,
    oauth: Arc<OAuth>,
    name: Arc<str>,
    resource: Arc<str>,
}

type HttpError = StreamableHttpError<reqwest::Error>;

impl Bearer {
    async fn send<T, Sent>(&self, send: impl Fn(String) -> Sent) -> Result<T, HttpError>
    where
        Sent: Future<Output = Result<T, HttpError>>,
    {
        let token = self.oauth.access(&self.name, &self.resource, false).await.map_err(refused)?;
        let first = match send(token).await {
            Err(StreamableHttpError::AuthRequired(first)) => first,
            other => return other,
        };
        let Ok(token) = self.oauth.access(&self.name, &self.resource, true).await else {
            return Err(StreamableHttpError::AuthRequired(first));
        };
        match send(token).await {
            Err(StreamableHttpError::AuthRequired(again)) => {
                self.oauth.give_up(&self.name).await;
                Err(StreamableHttpError::AuthRequired(again))
            }
            other => other,
        }
    }
}

fn refused(why: String) -> HttpError {
    StreamableHttpError::AuthRequired(AuthRequiredError::new(why))
}

impl StreamableHttpClient for Bearer {
    type Error = reqwest::Error;

    async fn post_message(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.send(|token| {
            self.http.post_message(uri.clone(), message.clone(), session_id.clone(), Some(token), custom_headers.clone())
        })
        .await
    }

    async fn post_message_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.send(|token| {
            self.http.post_message_with_max_sse_event_size(
                uri.clone(),
                message.clone(),
                session_id.clone(),
                Some(token),
                custom_headers.clone(),
                max_sse_event_size,
            )
        })
        .await
    }

    async fn post_message_with_response_limits(
        &self,
        uri: Arc<str>,
        message: ClientJsonRpcMessage,
        session_id: Option<Arc<str>>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        limits: StreamableHttpResponseLimits,
    ) -> Result<StreamableHttpPostResponse, HttpError> {
        self.send(|token| {
            self.http.post_message_with_response_limits(
                uri.clone(),
                message.clone(),
                session_id.clone(),
                Some(token),
                custom_headers.clone(),
                limits,
            )
        })
        .await
    }

    async fn delete_session(
        &self,
        uri: Arc<str>,
        session_id: Arc<str>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<(), HttpError> {
        self.send(|token| self.http.delete_session(uri.clone(), session_id.clone(), Some(token), custom_headers.clone())).await
    }

    async fn get_stream(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
    ) -> Result<BoxStream<'static, Result<sse_stream::Sse, SseError>>, HttpError> {
        self.send(|token| {
            self.http.get_stream(uri.clone(), session_id.clone(), last_event_id.clone(), Some(token), custom_headers.clone())
        })
        .await
    }

    async fn get_stream_with_max_sse_event_size(
        &self,
        uri: Arc<str>,
        session_id: Option<Arc<str>>,
        last_event_id: Option<String>,
        _auth_header: Option<String>,
        custom_headers: HashMap<HeaderName, HeaderValue>,
        max_sse_event_size: usize,
    ) -> Result<BoxStream<'static, Result<sse_stream::Sse, SseError>>, HttpError> {
        self.send(|token| {
            self.http.get_stream_with_max_sse_event_size(
                uri.clone(),
                session_id.clone(),
                last_event_id.clone(),
                Some(token),
                custom_headers.clone(),
                max_sse_event_size,
            )
        })
        .await
    }
}

impl Core {
    fn mcp_server_named(&self, name: &str) -> Result<McpServer, CoreError> {
        servers(&self.data_dir)
            .into_iter()
            .find(|server| server.name == name)
            .ok_or_else(|| CoreError::Invalid(format!("no MCP server {name}")))
    }

    /// What `target`, a URL or a command line, needs before it's added.
    pub(crate) fn mcp_probe(
        &self,
        target: String,
    ) -> Result<impl Future<Output = Result<Probe, CoreError>> + Send + 'static, CoreError> {
        if target.trim().is_empty() {
            return Err(CoreError::Invalid("give a server's URL or the command that starts it".into()));
        }
        let oauth = Arc::clone(&self.mcp_clients.oauth);
        Ok(async move { Ok(probe(&oauth.http, &target).await) })
    }

    /// Starts signing in to server `name`: the page to open in the browser.
    pub(crate) fn mcp_sign_in(
        &self,
        name: &str,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        let server = self.mcp_server_named(name)?;
        if server.oauth.is_none() {
            return Err(CoreError::Invalid(format!("{name} doesn't sign in with OAuth")));
        }
        let (front, oauth) = (self.front.clone(), Arc::clone(&self.mcp_clients.oauth));
        Ok(async move {
            let port = front.web().await?.port;
            oauth.begin(&server, port).await.map_err(CoreError::Invalid)
        })
    }

    pub(crate) fn mcp_sign_out(&self, name: &str) -> Result<&'static str, CoreError> {
        self.mcp_clients.oauth.sign_out(name).map_err(CoreError::Invalid)?;
        if let Ok(server) = self.mcp_server_named(name) {
            let clients = Arc::clone(&self.mcp_clients);
            tokio::spawn(async move { clients.forget(&server).await });
        }
        Ok("signed out")
    }

    /// Finishes a sign-in from the authorization server's redirect: the
    /// text the browser's tab shows.
    pub(crate) fn mcp_oauth_callback(
        &self,
        state: String,
        code: Option<String>,
        error: Option<String>,
    ) -> Result<impl Future<Output = Result<String, CoreError>> + Send + 'static, CoreError> {
        let (clients, data_dir) = (Arc::clone(&self.mcp_clients), self.data_dir.clone());
        Ok(async move {
            let name = clients.oauth.finish(&state, code, error).await.map_err(CoreError::Invalid)?;
            if let Some(server) = servers(&data_dir).into_iter().find(|server| server.name == name) {
                clients.forget(&server).await;
            }
            Ok(format!("Signed in to {name}. You can close this tab."))
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};

    use axum::extract::{Form, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{Value, json};

    use super::*;
    use crate::mcp_servers::Clients;

    #[derive(Default)]
    struct Memory(std::sync::Mutex<HashMap<String, String>>);

    impl Vault for Memory {
        fn read(&self, name: &str) -> Result<Option<String>, String> {
            Ok(locked(&self.0).get(name).cloned())
        }

        fn write(&self, name: &str, value: Option<&str>) -> Result<(), String> {
            match value {
                Some(value) => locked(&self.0).insert(name.to_owned(), value.to_owned()),
                None => locked(&self.0).remove(name),
            };
            Ok(())
        }
    }

    /// An authorization server, and an MCP server at `/mcp` that takes only
    /// its tokens; `/open` takes anyone, and `/token-only` a token it names
    /// no sign-in for.
    struct Fake {
        base: String,
        document: bool,
        registration: bool,
        refuse_renewal: AtomicBool,
        expires_in: AtomicI64,
        issued: AtomicU32,
        renewals: AtomicU32,
        /// The PKCE challenge each code was given for.
        codes: std::sync::Mutex<HashMap<String, String>>,
        access: std::sync::Mutex<HashSet<String>>,
        refresh: std::sync::Mutex<HashSet<String>>,
        registered: std::sync::Mutex<Vec<Value>>,
    }

    impl Fake {
        async fn start(document: bool, registration: bool) -> Arc<Self> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let port = listener.local_addr().expect("address").port();
            let fake = Arc::new(Self {
                base: format!("http://127.0.0.1:{port}"),
                document,
                registration,
                refuse_renewal: AtomicBool::new(false),
                expires_in: AtomicI64::new(3600),
                issued: AtomicU32::new(0),
                renewals: AtomicU32::new(0),
                codes: std::sync::Mutex::default(),
                access: std::sync::Mutex::default(),
                refresh: std::sync::Mutex::default(),
                registered: std::sync::Mutex::default(),
            });
            let not_here = || async { StatusCode::METHOD_NOT_ALLOWED };
            let app = Router::new()
                .route("/mcp", post(guarded).get(not_here).delete(not_here))
                .route("/open", post(|Json(body): Json<Value>| async move { answer(&body) }))
                .route(
                    "/token-only",
                    post(|| async { (StatusCode::UNAUTHORIZED, [("www-authenticate", "Bearer realm=\"fake\"")]) }),
                )
                .route("/.well-known/oauth-protected-resource/mcp", get(resource))
                .route("/.well-known/oauth-authorization-server/as", get(metadata))
                .route("/as/register", post(register_client))
                .route("/as/token", post(token))
                .with_state(Arc::clone(&fake));
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });
            fake
        }

        fn mcp(&self) -> String {
            format!("{}/mcp", self.base)
        }

        /// What the person signing in does at the authorization server: its
        /// redirect's `state` and `code`.
        fn authorize(&self, url: &str) -> (HashMap<String, String>, String) {
            let params: HashMap<String, String> =
                reqwest::Url::parse(url).expect("a URL").query_pairs().map(|(key, value)| (key.into(), value.into())).collect();
            let code = format!("code-{}", locked(&self.codes).len());
            locked(&self.codes).insert(code.clone(), params["code_challenge"].clone());
            (params, code)
        }

        fn revoke(&self) {
            locked(&self.access).clear();
        }

        fn issue(&self) -> Response {
            let n = self.issued.fetch_add(1, Ordering::SeqCst) + 1;
            let (access, refresh) = (format!("access-{n}"), format!("refresh-{n}"));
            locked(&self.access).insert(access.clone());
            locked(&self.refresh).insert(refresh.clone());
            Json(json!({
                "access_token": access,
                "refresh_token": refresh,
                "token_type": "Bearer",
                "expires_in": self.expires_in.load(Ordering::SeqCst),
            }))
            .into_response()
        }
    }

    fn answer(body: &Value) -> Response {
        let Some(id) = body.get("id").cloned() else { return StatusCode::ACCEPTED.into_response() };
        let result = match body["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": body["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "fake", "version": "1"},
            }),
            Some("tools/list") => {
                json!({"tools": [{"name": "echo", "inputSchema": {"type": "object"}, "annotations": {"readOnlyHint": true}}]})
            }
            _ => {
                return Json(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "no such method"}}))
                    .into_response();
            }
        };
        Json(json!({"jsonrpc": "2.0", "id": id, "result": result})).into_response()
    }

    async fn guarded(State(fake): State<Arc<Fake>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
        let token =
            headers.get("authorization").and_then(|value| value.to_str().ok()).and_then(|value| value.strip_prefix("Bearer "));
        if token.is_some_and(|token| locked(&fake.access).contains(token)) {
            return answer(&body);
        }
        let challenge = format!("Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"", fake.base);
        (StatusCode::UNAUTHORIZED, [("www-authenticate", challenge)]).into_response()
    }

    async fn resource(State(fake): State<Arc<Fake>>) -> Json<Value> {
        Json(json!({
            "resource": fake.mcp(),
            "authorization_servers": [format!("{}/as", fake.base)],
            "scopes_supported": ["read", "write"],
        }))
    }

    async fn metadata(State(fake): State<Arc<Fake>>) -> Json<Value> {
        let mut metadata = json!({
            "issuer": format!("{}/as", fake.base),
            "authorization_endpoint": format!("{}/as/authorize", fake.base),
            "token_endpoint": format!("{}/as/token", fake.base),
            "client_id_metadata_document_supported": fake.document,
        });
        if fake.registration {
            metadata["registration_endpoint"] = json!(format!("{}/as/register", fake.base));
        }
        Json(metadata)
    }

    async fn register_client(State(fake): State<Arc<Fake>>, Json(asked): Json<Value>) -> Json<Value> {
        locked(&fake.registered).push(asked);
        Json(json!({"client_id": "registered-1"}))
    }

    async fn token(State(fake): State<Arc<Fake>>, Form(form): Form<HashMap<String, String>>) -> Response {
        let refuse = |why: &str| {
            (StatusCode::BAD_REQUEST, Json(json!({"error": "invalid_grant", "error_description": why}))).into_response()
        };
        match form["grant_type"].as_str() {
            "authorization_code" => {
                let Some(challenge) = locked(&fake.codes).remove(&form["code"]) else { return refuse("unknown code") };
                if challenge_of(&form["code_verifier"]) != challenge {
                    return refuse("the verifier doesn't match the challenge");
                }
                if form.get("resource") != Some(&fake.mcp()) {
                    return refuse("the wrong resource");
                }
                fake.issue()
            }
            "refresh_token" => {
                if fake.refuse_renewal.load(Ordering::SeqCst) || !locked(&fake.refresh).remove(&form["refresh_token"]) {
                    return refuse("the refresh token was revoked");
                }
                fake.renewals.fetch_add(1, Ordering::SeqCst);
                fake.issue()
            }
            _ => refuse("no such grant"),
        }
    }

    fn signing_in(dir: &Path) -> (Arc<Memory>, Clients) {
        let vault = Arc::new(Memory::default());
        let oauth = OAuth::with_vault(dir, broadcast::channel(16).0, Arc::clone(&vault) as Arc<dyn Vault>);
        (vault, Clients::new(dir, oauth))
    }

    fn server(url: &str, client_id: Option<&str>) -> McpServer {
        McpServer {
            name: "fake".into(),
            url: Some(url.to_owned()),
            oauth: Some(OAuthSetup { client_id: client_id.map(str::to_owned) }),
            ..McpServer::default()
        }
    }

    /// Signs in to `server` as the person would: the page Silt opens, the
    /// authorization server's redirect, and Silt's exchange of its code.
    async fn sign_in(fake: &Fake, clients: &Clients, server: &McpServer) -> HashMap<String, String> {
        let page = clients.oauth.begin(server, 4567).await.expect("a page to open");
        let (params, code) = fake.authorize(&page);
        assert_eq!(clients.oauth.finish(&params["state"], Some(code), None).await, Ok("fake".to_owned()));
        params
    }

    #[test]
    fn a_servers_offered_name_comes_from_its_host_or_its_program() {
        let remote = |url: &str| offered_name(url, true);
        let local = |command: &str| offered_name(command, false);
        assert_eq!(remote("https://api.elevenlabs.io/v1/mcp"), "elevenlabs");
        assert_eq!(remote("https://mcp.linear.app/sse"), "linear");
        assert_eq!(remote("https://mcp.tracker.co.uk/mcp"), "tracker");
        assert_eq!(remote("http://127.0.0.1:8080/mcp"), "server");
        assert_eq!(local("uvx blender-mcp"), "blender");
        assert_eq!(local("npx -y @modelcontextprotocol/server-filesystem /tmp"), "filesystem");
        assert_eq!(local("python -m blender_mcp.server"), "blender");
        assert_eq!(local("/usr/local/bin/unreal-mcp --port 9000"), "unreal");
        assert_eq!(local("docker run -i --rm -e TOKEN ghcr.io/github/github-mcp-server"), "github");
        assert_eq!(local("silt mcp"), "silt-server", "Silt's own name stays Silt's");
    }

    #[test]
    fn a_challenges_parameters_are_read_quoted_or_not() {
        let header = r#"Bearer error="invalid_token", resource_metadata="https://a.example/.well-known/oauth-protected-resource", scope=read"#;
        assert_eq!(
            challenge_param(header, "resource_metadata").as_deref(),
            Some("https://a.example/.well-known/oauth-protected-resource")
        );
        assert_eq!(challenge_param(header, "scope").as_deref(), Some("read"));
        assert_eq!(challenge_param("Bearer realm=\"x\"", "resource_metadata"), None);
        assert_eq!(
            well_known("https://auth.example/tenant/", "oauth-authorization-server").as_deref(),
            Some("https://auth.example/.well-known/oauth-authorization-server/tenant")
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn probing_finds_whether_a_server_needs_nothing_a_token_or_signing_in() {
        let fake = Fake::start(true, false).await;
        let http = reqwest::Client::new();
        let probed = probe(&http, &fake.mcp()).await;
        let issuer = format!("{}/as", fake.base);
        assert_eq!(probed.needs, ProbeNeeds::OAuth { issuer, scopes: vec!["read".into(), "write".into()] }, "{probed:?}");
        assert!(probed.remote && probed.error.is_none());
        assert_eq!(probe(&http, &format!("{}/token-only", fake.base)).await.needs, ProbeNeeds::Token);
        assert_eq!(probe(&http, &format!("{}/open", fake.base)).await.needs, ProbeNeeds::Nothing);

        let unreachable = probe(&http, "http://127.0.0.1:1/mcp").await;
        assert!(unreachable.error.as_deref().is_some_and(|error| error.contains("couldn't reach 127.0.0.1")), "{unreachable:?}");
        let local = probe(&http, "uvx blender-mcp").await;
        assert_eq!((local.remote, local.name.as_str(), local.needs, local.error), (false, "blender", ProbeNeeds::Nothing, None));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn signing_in_with_silts_client_document_reaches_the_server_with_its_token() {
        let dir = tempfile::tempdir().expect("dir");
        let fake = Fake::start(true, true).await;
        let (vault, clients) = signing_in(dir.path());
        let server = server(&fake.mcp(), None);
        assert_eq!(sign_in_state(dir.path(), &server), ServerSignIn::Needed);
        let needed = clients.tools(&server).await.expect_err("not signed in");
        assert!(needed.contains("ask the person to sign in to fake in Silt"), "{needed}");

        let params = sign_in(&fake, &clients, &server).await;
        assert_eq!(params["client_id"], CLIENT_DOCUMENT, "the document, before registering");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:4567/oauth/callback");
        assert_eq!((params["response_type"].as_str(), params["code_challenge_method"].as_str()), ("code", "S256"));
        assert_eq!((params["resource"].as_str(), params["scope"].as_str()), (fake.mcp().as_str(), "read write"));
        assert!(locked(&fake.registered).is_empty());

        assert!(matches!(sign_in_state(dir.path(), &server), ServerSignIn::SignedIn { refreshed_ms: Some(_), .. }));
        let kept = locked(&vault.0).get("mcp-oauth/fake").cloned().expect("kept in the vault");
        assert!(kept.contains("access-1") && kept.contains(CLIENT_DOCUMENT), "{kept}");
        let noted = std::fs::read_to_string(dir.path().join(KNOWN_FILE)).expect("noted");
        assert!(!noted.contains("access-"), "no token outside the vault: {noted}");

        let tools = clients.tools(&server).await.expect("reached with the token");
        assert_eq!(tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["echo"]);
        let elsewhere = McpServer { url: Some(format!("{}/open", fake.base)), ..server.clone() };
        let refused = clients.tools(&elsewhere).await.expect_err("tokens go only where they were given for");
        assert!(refused.contains("needs signing in"), "{refused}");
        let replayed = clients.oauth.finish(&params["state"], Some("code-0".into()), None).await.expect_err("used once");
        assert!(replayed.contains("isn't a sign-in Silt is waiting for"), "{replayed}");

        rename_in(vault.as_ref(), dir.path(), "fake", "renamed").expect("renamed");
        let renamed = McpServer { name: "renamed".into(), ..server.clone() };
        assert!(matches!(sign_in_state(dir.path(), &renamed), ServerSignIn::SignedIn { .. }), "the sign-in goes with the name");
        assert_eq!(sign_in_state(dir.path(), &server), ServerSignIn::Needed);
        assert!(locked(&vault.0).contains_key("mcp-oauth/renamed") && !locked(&vault.0).contains_key("mcp-oauth/fake"));
        clients.tools(&renamed).await.expect("reached under its new name");
        rename_in(vault.as_ref(), dir.path(), "renamed", "fake").expect("renamed back");

        clients.oauth.sign_out("fake").expect("signed out");
        assert_eq!(sign_in_state(dir.path(), &server), ServerSignIn::Needed);
        assert!(locked(&vault.0).is_empty());
        let signed_out = clients.tools(&server).await.expect_err("signed out");
        assert!(signed_out.contains("sign in to fake in Silt"), "{signed_out}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn without_the_document_silt_registers_itself_else_takes_the_pasted_client_id() {
        let dir = tempfile::tempdir().expect("dir");
        let registering = Fake::start(false, true).await;
        let (_, clients) = signing_in(dir.path());
        let params = sign_in(&registering, &clients, &server(&registering.mcp(), Some("pasted"))).await;
        assert_eq!(params["client_id"], "registered-1");
        let registered = locked(&registering.registered).clone();
        assert_eq!(registered[0]["redirect_uris"], json!(["http://127.0.0.1:4567/oauth/callback"]));
        assert_eq!(registered[0]["token_endpoint_auth_method"], "none");
        assert!(clients.tools(&server(&registering.mcp(), Some("pasted"))).await.is_ok());

        let neither = Fake::start(false, false).await;
        let params = sign_in(&neither, &clients, &server(&neither.mcp(), Some("pasted"))).await;
        assert_eq!(params["client_id"], "pasted");
        let refused = clients.oauth.begin(&server(&neither.mcp(), None), 4567).await.expect_err("no client to be");
        assert!(refused.contains("paste the client ID"), "{refused}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_token_is_renewed_when_it_runs_out_and_a_refused_renewal_asks_to_sign_in_again() {
        let dir = tempfile::tempdir().expect("dir");
        let fake = Fake::start(true, false).await;
        let (_, clients) = signing_in(dir.path());
        let server = server(&fake.mcp(), None);
        fake.expires_in.store(0, Ordering::SeqCst);
        sign_in(&fake, &clients, &server).await;
        fake.expires_in.store(3600, Ordering::SeqCst);
        clients.tools(&server).await.expect("renewed before it was sent");
        assert_eq!(fake.renewals.load(Ordering::SeqCst), 1);

        fake.revoke();
        clients.tools(&server).await.expect("refused once, renewed, then taken");
        assert_eq!(fake.renewals.load(Ordering::SeqCst), 2);

        fake.revoke();
        fake.refuse_renewal.store(true, Ordering::SeqCst);
        let expired = clients.tools(&server).await.expect_err("renewing it was refused");
        assert!(expired.contains("ask the person to sign in to fake again in Silt"), "{expired}");
        let ServerSignIn::Expired { why } = sign_in_state(dir.path(), &server) else { panic!("expired") };
        assert!(why.contains("refresh token was revoked"), "{why}");
    }
}

//! Asynchronous client for a trusted process running as the local Silt user.
pub mod automation;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
pub use silt_proto::view::{Mine, ThreadUsageView};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("daemon access denied")]
    AccessDenied,
    #[error("daemon does not support attributed automation")]
    Unsupported,
    #[error("cannot reach daemon")]
    Connect(#[source] io::Error),
    #[error("daemon transport failed")]
    Transport(#[from] io::Error),
    #[error("daemon request deadline expired")]
    Timeout,
    #[error("incompatible daemon protocol")]
    Protocol,
    #[error("daemon refused the request: {0}")]
    Refused(String),
    #[error("event stream lost; refresh status")]
    StreamLost,
}

#[derive(Default, Debug)]
pub enum Endpoint {
    #[default]
    Default,
    Home(PathBuf),
    Socket(PathBuf),
}

#[cfg(unix)]
type Stream = tokio::net::UnixStream;
#[cfg(windows)]
type Stream = tokio::net::windows::named_pipe::NamedPipeClient;

async fn open(path: &Path) -> Result<Stream, Error> {
    let connect_error =
        |e: io::Error| if e.kind() == io::ErrorKind::PermissionDenied { Error::AccessDenied } else { Error::Connect(e) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = tokio::fs::symlink_metadata(path).await.map_err(connect_error)?;
        if metadata.uid() != silt_os::uid() {
            return Err(Error::AccessDenied);
        }
        let stream = Stream::connect(path).await.map_err(connect_error)?;
        if stream.peer_cred().map_err(connect_error)?.uid() != silt_os::uid() {
            return Err(Error::AccessDenied);
        }
        Ok(stream)
    }
    #[cfg(windows)]
    {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || silt_os::pipe::connect_async(&path))
            .await
            .map_err(|_| Error::Protocol)?
            .map_err(connect_error)
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    socket: PathBuf,
    deadline: Duration,
    automation: bool,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Reply<T> {
    Ok { data: T },
    Error { message: String },
}

async fn send(stream: &mut Stream, body: Value) -> Result<(), Error> {
    let mut line = body.to_string().into_bytes();
    line.push(b'\n');
    stream.write_all(&line).await?;
    Ok(())
}

async fn reply<T: DeserializeOwned>(stream: &mut BufReader<Stream>) -> Result<T, Error> {
    let mut line = String::new();
    stream.read_line(&mut line).await?;
    match serde_json::from_str(&line).map_err(|_| Error::Protocol)? {
        Reply::Ok { data } => Ok(data),
        Reply::Error { message } => Err(Error::Refused(message)),
    }
}

impl Client {
    pub async fn connect(endpoint: Endpoint, deadline: Duration) -> Result<Self, Error> {
        let socket = match endpoint {
            Endpoint::Socket(path) => path,
            Endpoint::Default => silt_os::socket::socket_path_in(&silt_os::data_dir()),
            Endpoint::Home(path) => silt_os::socket::socket_path_in(&path),
        };
        let mut client = Self { socket, deadline, automation: false };
        if client.call::<String>(json!({"request":"ping"})).await? != "pong" {
            return Err(Error::Protocol);
        }
        client.automation = match client.call::<u32>(json!({"request":"automation_version"})).await {
            Ok(version) => version == 1,
            Err(Error::Refused(message)) if message.contains("unknown variant") => false,
            Err(error) => return Err(error),
        };
        Ok(client)
    }

    async fn call<T: DeserializeOwned>(&self, body: Value) -> Result<T, Error> {
        self.exchange(body, &mut false).await
    }

    async fn exchange<T: DeserializeOwned>(&self, body: Value, started: &mut bool) -> Result<T, Error> {
        tokio::time::timeout(self.deadline, async {
            let mut stream = open(&self.socket).await?;
            *started = true;
            send(&mut stream, body).await?;
            reply(&mut BufReader::new(stream)).await
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    pub async fn find_by_label(
        &self,
        workspace: &str,
        key: &str,
        value: &str,
    ) -> Result<Vec<silt_proto::view::ThreadSummary>, Error> {
        let threads: Vec<silt_proto::view::ThreadSummary> = self.call(json!({"request":"threads"})).await?;
        Ok(threads
            .into_iter()
            .filter(|t| t.workspace.as_deref() == Some(workspace) && t.labels.get(key).is_some_and(|v| v == value))
            .collect())
    }

    pub async fn status(&self, thread: &str) -> Result<Status, Error> {
        self.call(json!({"request":"thread_status","thread":thread})).await
    }
    /// Cumulative accounting. Consult unpriced_tokens and each model's price source before reporting a total cost.
    pub async fn thread_usage(&self, thread: &str) -> Result<ThreadUsage, Error> {
        self.call(json!({"request":"thread_usage","thread":thread})).await
    }
    pub async fn agent_usage(&self, agent: &str, thread: Option<&str>, refresh: bool) -> Result<AgentUsage, Error> {
        self.call(json!({"request":"agent_usage","agent":agent,"thread":thread,"refresh":refresh})).await
    }
    pub async fn agents(&self) -> Result<Option<Vec<Agent>>, Error> {
        #[derive(Deserialize)]
        struct Choices {
            agents: Vec<Agent>,
        }
        match self.call::<Choices>(json!({"request":"acp_agents"})).await {
            Ok(choices) => Ok(Some(choices.agents)),
            Err(Error::Refused(message)) if message.contains("unknown variant") => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub async fn set_settled(&self, thread: &str, settled: bool) -> Result<Mine, Error> {
        self.call(json!({"request":"thread_state","thread":thread,"change":{"settled":settled}})).await
    }
    pub async fn labels(
        &self,
        thread: &str,
        set: &[(String, String)],
        remove: &[String],
    ) -> Result<BTreeMap<String, String>, Error> {
        self.call(json!({"request":"thread_label","thread":thread,"set":set,"remove":remove})).await
    }
    pub async fn stop(&self, thread: &str) -> Result<(), Error> {
        self.call::<Value>(json!({"request":"acp_stop","thread":thread})).await?;
        Ok(())
    }
    /// Subscribe before reading the authoritative snapshot, including after reconnect.
    pub async fn observe(&self, thread: &str) -> Result<(Events, Status), Error> {
        let stream = tokio::time::timeout(self.deadline, async {
            let mut stream = open(&self.socket).await?;
            send(&mut stream, json!({"request":"events","topics":["threads",format!("thread:{thread}")]})).await?;
            let mut stream = BufReader::new(stream);
            reply::<Value>(&mut stream).await?;
            Ok::<_, Error>(stream)
        })
        .await
        .map_err(|_| Error::Timeout)??;
        Ok((Events { lines: stream.lines() }, self.status(thread).await?))
    }
}

pub struct Events {
    lines: tokio::io::Lines<BufReader<Stream>>,
}
#[derive(Debug, Deserialize)]
pub struct Event {
    pub event: String,
    pub thread: Option<String>,
    pub deltas: Option<usize>,
}
impl Events {
    /// Update the subscribed threads. For an acknowledged fresh snapshot use Client::observe.
    pub async fn change(&mut self, subscribe: &[String], unsubscribe: &[String]) -> Result<(), Error> {
        let topics = |ids: &[String]| ids.iter().map(|id| format!("thread:{id}")).collect::<Vec<_>>();
        send(self.lines.get_mut().get_mut(), json!({"subscribe":topics(subscribe),"unsubscribe":topics(unsubscribe)})).await
    }

    pub async fn next(&mut self) -> Result<Event, Error> {
        let line = self.lines.next_line().await?.ok_or(Error::StreamLost)?;
        let event: Event = serde_json::from_str(&line).map_err(|_| Error::Protocol)?;
        if event.event == "lagged" {
            return Err(Error::StreamLost);
        }
        Ok(event)
    }
}

#[derive(Debug, Deserialize)]
pub struct Context {
    pub used: u64,
    pub size: u64,
}
#[derive(Debug, Deserialize)]
pub struct Status {
    pub model: Option<String>,
    pub context: Option<Context>,
    pub run: Option<uuid::Uuid>,
    pub thread: String,
    pub running: bool,
    pub agent: Option<String>,
    pub agent_id: Option<String>,
    pub state: silt_proto::AgentState,
    pub waiting_on_owner: bool,
    pub queued: usize,
    pub settled: bool,
    pub start_error: Option<silt_proto::StartErrorKind>,
    pub error: Option<String>,
}
/// Cumulative token and pricing data for the thread and its family.
#[derive(Debug, Deserialize)]
pub struct ThreadUsage {
    #[serde(flatten)]
    pub accounting: ThreadUsageView,
    /// Number of cache hits, only where the provider counted individual hits.
    pub cache_hits: Option<u64>,
}

impl ThreadUsage {
    /// Estimated cost of this thread when its recorded usage is fully priced.
    pub fn estimated_cost_usd(&self) -> Option<f64> {
        (!self.accounting.models.is_empty() && self.accounting.unpriced_tokens == 0).then_some(self.accounting.cost_usd)
    }
}

#[derive(Debug, Deserialize)]
pub struct AgentUsage {
    pub page: Option<String>,
    pub agent: String,
    pub plan: Option<String>,
    pub recorded: bool,
    pub read_ms: i64,
    pub limits: Vec<Window>,
    pub unavailable: Option<String>,
}
#[derive(Debug, Deserialize)]
pub struct Window {
    pub name: String,
    pub used_percent: f64,
    pub resets_at_ms: Option<i64>,
}
#[derive(Debug, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub settings: Option<Vec<Setting>>,
}
#[derive(Debug, Deserialize)]
pub struct Setting {
    pub id: String,
    pub category: Option<String>,
    pub current: String,
    pub choices: Vec<Choice>,
}
#[derive(Debug, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_extra_quota_windows_and_recorded_unavailability() {
        let value = json!({"agent":"test","plan":null,"recorded":true,"read_ms":123,
        "unavailable":"offline","limits":[{"name":"monthly","used_percent":12.5,"resets_at_ms":null}]});
        let usage: AgentUsage = serde_json::from_value(value).unwrap();
        assert_eq!(usage.unavailable.as_deref(), Some("offline"));
        assert!(usage.recorded);
        assert_eq!(usage.limits[0].name, "monthly");
        assert_eq!(usage.limits[0].resets_at_ms, None);
    }

    #[test]
    fn unpriced_usage_and_unknown_cache_hits_stay_distinct_from_zero() {
        let counts = json!({"input":12,"output":3,"cache_read":0,"cache_write":0});
        let usage:ThreadUsage=serde_json::from_value(json!({
            "thread_id":"t","family_id":"f","cost_usd":0.0,"cost_by_type":{"input":0,"output":0,"cache_read":0,"cache_write":0,"total":0},
            "cache_savings_usd":0,"tokens":counts,"total_tokens":15,"unpriced_tokens":15,"local":false,
            "models":[{"model":"unlisted","cost_usd":0,"tokens":counts,"total_tokens":15,"cost_source":"unpriced","local":false}],
            "subagent_runs":0,"subagent_cost_usd":0,"subagent_tokens":0,"family_threads":2,"family_cost_usd":0,"family_tokens":20
        })).unwrap();
        assert_eq!(usage.accounting.family_tokens, 20);
        assert_eq!(usage.accounting.total_tokens, 15);
        assert_eq!(usage.estimated_cost_usd(), None);
        assert_eq!(usage.cache_hits, None);
    }

    #[test]
    fn older_status_has_unknown_run_model_and_context() {
        let status: Status = serde_json::from_value(json!({"thread":"t","running":true,"state":"idle",
        "waiting_on_owner":false,"queued":0,"settled":false}))
        .unwrap();
        assert!(status.run.is_none() && status.model.is_none() && status.context.is_none());
    }
}

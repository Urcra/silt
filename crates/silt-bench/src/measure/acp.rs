//! An ACP agent's thread, started and prompted from the web UI on the
//! real-shaped store (ADR 0178), with `silt-fake-agent`, whose turn takes
//! 300 ms: what Silt itself puts between a person's prompt and the agent's
//! answer on the page. A local model's thread goes the same way, through
//! the daemon's gateway, with the model's own time on top.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use exn::{Exn, ResultExt};
use serde_json::{Value, json};
use silt_daemon::protocol::Request;

use super::real_shape::{Api, copy};
use crate::budgets::{ACP_PROMPT, ACP_START, Measured};
use crate::daemon::{Daemon, Home};
use crate::fixtures::write_repo;
use crate::generate::{self, Scale};
use crate::shape::Profile;
use crate::{BenchError, fail};

const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn measure(
    silt: &Path,
    root: &Path,
    fixtures: &Path,
    profile: &Profile,
    scale: Scale,
) -> Result<Vec<(&'static str, Measured)>, Exn<BenchError>> {
    let (data, _) = generate::cached(fixtures, profile, scale, silt).await?;
    let home = Home::new(silt, root);
    copy(&data, &home.data)?;
    let fake = silt.with_file_name("silt-fake-agent");
    if !fake.is_file() {
        return Err(fail(format!(
            "{} isn't built; build it with `cargo build --profile perf -p silt-fake-agent`",
            fake.display()
        )));
    }
    let agents = json!([{ "id": "bench", "name": "Bench", "command": fake }]);
    fs::write(home.data.join("agents.json"), agents.to_string()).or_raise(|| BenchError("cannot write agents.json".into()))?;
    let repo = root.join("repo");
    write_repo(&repo, 100).or_raise(|| BenchError("cannot write the repository".into()))?;
    let repo = silt_os::canonicalize(&repo).or_raise(|| BenchError("cannot resolve the repository".into()))?;

    let daemon = home.start()?;
    let url = home.request(&Request::OpenWeb { cwd: None, once: false })?;
    let api = Api::new(url.as_str().ok_or_else(|| fail(format!("the daemon gave no web address: {url}")))?)?;
    api.get("/api/threads").await?;
    // An agent run once, as its program is then in the page cache.
    let warm = api.post("/api/agents/start", &json!({ "clone": repo, "agent": "bench", "prompt": "warm" })).await?;
    answered(&api, &thread_of(&warm)?, "Done: warm", Instant::now()).await?;

    let start = Instant::now();
    let started = api.post("/api/agents/start", &json!({ "clone": repo, "agent": "bench", "prompt": "hello" })).await?;
    let thread = thread_of(&started)?;
    let first = answered(&api, &thread, "Done: hello", start).await?;
    let start = Instant::now();
    api.post(&format!("/api/threads/{thread}/agent/prompt"), &json!({ "text": "again" })).await?;
    let next = answered(&api, &thread, "Done: again", start).await?;
    Daemon::stop(daemon)?;
    Ok(vec![(ACP_START, Measured::Time(first)), (ACP_PROMPT, Measured::Time(next))])
}

fn thread_of(started: &Value) -> Result<String, Exn<BenchError>> {
    started
        .as_str()
        .or_else(|| started["thread"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| fail(format!("starting an agent gave no thread: {started}")))
}

/// How long since `start` until `text` is on the thread's page.
async fn answered(api: &Api, thread: &str, text: &str, start: Instant) -> Result<Duration, Exn<BenchError>> {
    loop {
        let (history, at) = api.get(&format!("/api/threads/{thread}/history?tail=50")).await?;
        let entries = history["entries"].as_array().cloned().unwrap_or_default();
        if entries.iter().any(|entry| entry["text"].as_str() == Some(text)) {
            return Ok(at - start);
        }
        if start.elapsed() > ANSWER_TIMEOUT {
            return Err(fail(format!("the agent's answer {text:?} never showed: {history}")));
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

//! With `FAKE_ACP_ECHOES_VERSION`, as Antigravity's adapter does: asked for
//! a newer protocol in `initialize`, it says it speaks that one while still
//! answering in v1's shape. The ACP library answers with the version it
//! speaks, so the answer is changed on its way out.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_client_protocol::Lines;
use futures_util::{Sink, Stream};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub(crate) fn on() -> bool {
    std::env::var_os("FAKE_ACP_ECHOES_VERSION").is_some()
}

type Outgoing = Pin<Box<dyn Sink<String, Error = std::io::Error> + Send>>;
type Incoming = Pin<Box<dyn Stream<Item = std::io::Result<String>> + Send>>;

pub(crate) fn stdio() -> Lines<Outgoing, Incoming> {
    let asked = Arc::new(AtomicU64::new(1));
    let heard = asked.clone();
    let incoming = futures_util::stream::unfold(BufReader::new(tokio::io::stdin()).lines(), move |mut lines| {
        let heard = heard.clone();
        async move {
            let line = lines.next_line().await.transpose()?;
            if let Ok(line) = &line
                && let Some(version) = asked_for(line)
            {
                heard.store(version, Ordering::SeqCst);
            }
            Some((line, lines))
        }
    });
    let outgoing = futures_util::sink::unfold(tokio::io::stdout(), move |mut stdout, line: String| {
        let asked = asked.load(Ordering::SeqCst);
        async move {
            stdout.write_all(echoed(line, asked).as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
            Ok::<_, std::io::Error>(stdout)
        }
    });
    Lines::new(Box::pin(outgoing), Box::pin(incoming))
}

fn asked_for(line: &str) -> Option<u64> {
    let message: Value = serde_json::from_str(line).ok()?;
    (message.get("method")? == "initialize").then_some(())?;
    message.pointer("/params/protocolVersion")?.as_u64()
}

fn echoed(line: String, asked: u64) -> String {
    let Ok(mut message) = serde_json::from_str::<Value>(&line) else { return line };
    match message.pointer_mut("/result/protocolVersion") {
        Some(version) if asked > 1 => *version = asked.into(),
        _ => return line,
    }
    message.to_string()
}

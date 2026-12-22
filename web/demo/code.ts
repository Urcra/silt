// The files of `ferry`, a made-up uploader, that the demo's agents change.

export const UPLOAD_BEFORE = `use crate::{Client, Part, Receipt, UploadError};

/// Sends one part of a file, and answers with the server's receipt for it.
pub async fn send_part(client: &Client, part: &Part) -> Result<Receipt, UploadError> {
    let reply = client.put(&part.url).body(part.bytes.clone()).send().await?;
    if !reply.status().is_success() {
        return Err(UploadError::Refused(reply.status()));
    }
    Ok(reply.json().await?)
}
`

export const SEND_OLD = `    let reply = client.put(&part.url).body(part.bytes.clone()).send().await?;
    if !reply.status().is_success() {
        return Err(UploadError::Refused(reply.status()));
    }
    Ok(reply.json().await?)`

export const SEND_NEW = `    let mut backoff = Backoff::default();
    loop {
        let reply = client.put(&part.url).body(part.bytes.clone()).send().await?;
        let status = reply.status();
        if status.is_success() {
            return Ok(reply.json().await?);
        }
        match backoff.next_delay(status, reply.headers()) {
            Some(delay) => tokio::time::sleep(delay).await,
            None => return Err(UploadError::Refused(status)),
        }
    }`

export const UPLOAD_AFTER = UPLOAD_BEFORE.replace(
  'use crate::{Client, Part, Receipt, UploadError};\n',
  'use crate::retry::Backoff;\nuse crate::{Client, Part, Receipt, UploadError};\n',
).replace(SEND_OLD, SEND_NEW)

export const WAIT_FIXED = `        let delay = self.ceiling;
        self.ceiling = (delay * 2).min(LONGEST);
        Some(delay)`

export const WAIT_JITTER = `        if let Some(asked) = retry_after(headers) {
            return Some(asked.min(LONGEST));
        }
        let ceiling = self.ceiling;
        self.ceiling = (ceiling * 2).min(LONGEST);
        Some(rand::random_range(Duration::ZERO..=ceiling))`

export const RETRY_FIRST = `use std::time::Duration;

use http::{HeaderMap, StatusCode};

const TRIES: u32 = 5;
const LONGEST: Duration = Duration::from_secs(30);

/// How long to wait before each retry of a part.
pub struct Backoff {
    tried: u32,
    ceiling: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self { tried: 0, ceiling: Duration::from_millis(250) }
    }
}

impl Backoff {
    /// The wait before the next try, or none when trying again won't help.
    pub fn next_delay(&mut self, status: StatusCode, headers: &HeaderMap) -> Option<Duration> {
        if !status.is_server_error() || self.tried == TRIES {
            return None;
        }
        self.tried += 1;
${WAIT_FIXED}
    }
}
`

export const RETRY_AFTER = `${RETRY_FIRST.replace(WAIT_FIXED, WAIT_JITTER).replace(
  'use http::{HeaderMap, StatusCode};',
  'use http::{HeaderMap, StatusCode, header};',
)}
/// The server's own \`Retry-After\`, when it names one in seconds.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers.get(header::RETRY_AFTER)?.to_str().ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}
`

export const RESUME_BEFORE = `/// The parts of an upload the server hasn't acknowledged.
pub fn missing(parts: &[Part], receipts: &[Receipt]) -> Vec<Part> {
    parts.iter().filter(|part| !receipts.iter().any(|receipt| receipt.part == part.number)).cloned().collect()
}
`

export const RESUME_AFTER = `use std::collections::HashSet;

/// The parts of an upload the server hasn't acknowledged.
pub fn missing(parts: &[Part], receipts: &[Receipt]) -> Vec<Part> {
    let done: HashSet<u32> = receipts.iter().map(|receipt| receipt.part).collect();
    parts.iter().filter(|part| !done.contains(&part.number)).cloned().collect()
}
`

export const CARGO_BEFORE = `[package]
name = "ferry"
version = "0.8.2"
edition = "2024"

[dependencies]
http = "1"
reqwest = { version = "0.12", features = ["json"] }
serde = { version = "1", features = ["derive"] }
tokio = { version = "1", features = ["fs", "macros", "rt-multi-thread", "time"] }
`

export const CARGO_AFTER = CARGO_BEFORE.replace('reqwest = { version = "0.12"', 'reqwest = { version = "0.13"')

export const README = `# ferry

Uploads large files in parts, and picks up where it stopped.
`

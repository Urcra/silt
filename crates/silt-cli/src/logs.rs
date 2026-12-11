//! How each of `silt`'s long-running processes logs (ADR 0173), through
//! `silt_logging`. Reading the logs back is `silt_daemon::log_files`'.

use std::io;
use std::path::Path;

use silt_daemon::log_files::{self, ROTATE_AT};
use silt_logging::{JsonLayer, KEEP};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Sets up the daemon's logging: its log file always, and text on stderr
/// as well when it runs in a terminal rather than in the background.
pub fn init_daemon(logs: &Path, in_background: bool) {
    let file = JsonLayer::file(log_files::log_path_in(logs), ROTATE_AT, KEEP);
    let terminal = (!in_background).then(|| tracing_subscriber::fmt::layer().with_writer(io::stderr));
    let failed = file.as_ref().err().map(ToString::to_string);
    tracing_subscriber::registry().with(silt_logging::filter()).with(file.ok()).with(terminal).init();
    if let Some(error) = failed {
        tracing::error!(%error, logs = %logs.display(), "the daemon's log can't be written; it logs nowhere but stderr");
    }
    silt_logging::report_panics();
}

/// A hook's log, shared by every hook process: they're many and short, so
/// it's small, and a hook writes to it only what's worth a line.
const HOOKS_ROTATE_AT: u64 = 4 << 20;
const HOOKS_KEEP: usize = 1;

/// Sets up a hook process's logging, into `logs/hooks.jsonl`, once it has
/// something to say: most hooks have nothing, and never open it.
pub fn init_hook(logs: &Path) {
    if let Ok(file) = JsonLayer::file(logs.join("hooks.jsonl"), HOOKS_ROTATE_AT, HOOKS_KEEP) {
        let _ = tracing_subscriber::registry().with(silt_logging::filter()).with(file).try_init();
    }
}

/// Sets up a server's logging, on stderr: as text, or as JSON with
/// `SILT_LOG_FORMAT=json` for a collector that reads it.
pub fn init_server() {
    let json = std::env::var("SILT_LOG_FORMAT").is_ok_and(|format| format == "json");
    let as_json = json.then(JsonLayer::stderr);
    let as_text = (!json).then(|| tracing_subscriber::fmt::layer().with_writer(io::stderr));
    tracing_subscriber::registry().with(silt_logging::filter()).with(as_json).with(as_text).init();
    silt_logging::report_panics();
}

//! Silt's logs (ADR 0173): a JSON object a line, in files rotated by size
//! and age, so a log can be read by a program, filtered by run and handed
//! to whoever looks into a problem. The daemon, a hook recording on its own
//! and the desktop app each write one into the data dir's `logs/`.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

/// How many files rotated out of a log are kept.
pub const KEEP: usize = 4;

/// A file rotated out longer ago than this is dropped, however few there
/// are: a quiet machine's log would otherwise reach back years.
pub const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// A rotation that failed, as on Windows while another program has the
/// file open, is tried again after this much more.
const RETRY_AFTER: u64 = 1 << 20;

/// What a line's fields start with; a field of an event by the same name is
/// kept as `field.<name>`.
const RESERVED: [&str; 7] = ["ts", "level", "target", "os_thread", "pid", "msg", "spans"];

/// `SILT_LOG`'s filter, `info` by default.
pub fn filter() -> EnvFilter {
    EnvFilter::try_from_env("SILT_LOG").unwrap_or_else(|_| "info".into())
}

/// Panics go to the log too, with the thread they came on and where they
/// were called from: on Windows a background process has nothing else.
pub fn report_panics() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        tracing::error!(backtrace, "panicked: {info}");
        report(info);
    }));
}

enum Sink {
    File(RotatingFile),
    Stderr,
}

/// Writes each event as one line of JSON.
pub struct JsonLayer {
    sink: Arc<Mutex<Sink>>,
    pid: u32,
}

impl JsonLayer {
    /// Into the file at `path`, rotated once `rotate_at` big with `keep`
    /// files kept.
    pub fn file(path: PathBuf, rotate_at: u64, keep: usize) -> io::Result<Self> {
        Ok(Self::new(Sink::File(RotatingFile::open(path, rotate_at, keep)?)))
    }

    pub fn stderr() -> Self {
        Self::new(Sink::Stderr)
    }

    fn new(sink: Sink) -> Self {
        Self { sink: Arc::new(Mutex::new(sink)), pid: std::process::id() }
    }
}

impl<S> tracing_subscriber::Layer<S> for JsonLayer
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    fn on_event(&self, event: &Event<'_>, context: Context<'_, S>) {
        let spans: Vec<&str> =
            context.event_scope(event).map(|scope| scope.from_root().map(|span| span.name()).collect()).unwrap_or_default();
        let thread = std::thread::current();
        let line = json_line(event, &Stamp::now(), thread.name().unwrap_or("unnamed"), self.pid, &spans);
        let mut sink = self.sink.lock().unwrap_or_else(PoisonError::into_inner);
        // A log that can't be written has nowhere to say so.
        let _ = match &mut *sink {
            Sink::File(file) => file.write_line(line.as_bytes()),
            Sink::Stderr => io::stderr().lock().write_all(line.as_bytes()),
        };
    }
}

/// The line an event is logged as, ending in a newline.
fn json_line(event: &Event<'_>, stamp: &Stamp, thread: &str, pid: u32, spans: &[&str]) -> String {
    let mut fields = Fields::default();
    event.record(&mut fields);
    let metadata = event.metadata();
    let mut line = String::with_capacity(256);
    let quoted = |text: &str| Value::String(text.to_owned()).to_string();
    let _ = write!(
        line,
        // The OS thread isn't `thread`, which is Silt's in the events that
        // name one.
        r#"{{"ts":"{stamp}","level":"{}","target":{},"os_thread":{},"pid":{pid},"msg":{}"#,
        level_name(*metadata.level()),
        quoted(metadata.target()),
        quoted(thread),
        quoted(&fields.message),
    );
    if !spans.is_empty() {
        let _ = write!(line, r#","spans":{}"#, Value::from(spans.to_vec()));
    }
    for (name, value) in fields.values {
        let name = if RESERVED.contains(&name.as_str()) { format!("field.{name}") } else { name };
        let _ = write!(line, ",{}:{value}", quoted(&name));
    }
    line.push_str("}\n");
    line
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::ERROR => "ERROR",
        Level::WARN => "WARN",
        Level::INFO => "INFO",
        Level::DEBUG => "DEBUG",
        Level::TRACE => "TRACE",
    }
}

/// An event's message and its other fields, numbers and flags kept as such.
#[derive(Default)]
struct Fields {
    message: String,
    values: Vec<(String, Value)>,
}

impl Fields {
    fn keep(&mut self, field: &Field, value: Value) {
        self.values.push((field.name().to_owned(), value));
    }
}

impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let text = format!("{value:?}");
        if field.name() == "message" {
            self.message = text;
        } else {
            self.keep(field, Value::String(text));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            value.clone_into(&mut self.message);
        } else {
            self.keep(field, Value::String(value.to_owned()));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.keep(field, Value::from(value));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.keep(field, Value::from(value));
    }

    fn record_u128(&mut self, field: &Field, value: u128) {
        self.keep(field, u64::try_from(value).map_or_else(|_| Value::String(value.to_string()), Value::from));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.keep(field, Value::from(value));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.keep(field, Value::from(value));
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.keep(field, Value::String(value.to_string()));
    }
}

/// When an event happened, in UTC to the millisecond.
struct Stamp(time::OffsetDateTime);

impl Stamp {
    fn now() -> Self {
        Self(time::OffsetDateTime::now_utc())
    }
}

impl std::fmt::Display for Stamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let at = self.0;
        write!(
            f,
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            at.year(),
            u8::from(at.month()),
            at.day(),
            at.hour(),
            at.minute(),
            at.second(),
            at.millisecond()
        )
    }
}

/// The `n`th file rotated out of `path`: `daemon.jsonl` → `daemon.<n>.jsonl`.
pub fn rotated(path: &Path, n: usize) -> PathBuf {
    let stem = path.file_stem().map(|stem| stem.to_string_lossy().into_owned()).unwrap_or_default();
    let name = match path.extension() {
        Some(extension) => format!("{stem}.{n}.{}", extension.to_string_lossy()),
        None => format!("{stem}.{n}"),
    };
    path.with_file_name(name)
}

/// Drops the files rotated out of `path` last written before `kept_for`
/// ago.
pub fn drop_old(path: &Path, kept_for: Duration, now: SystemTime) {
    for n in 1..=KEEP {
        let old = rotated(path, n);
        let written = fs::metadata(&old).and_then(|metadata| metadata.modified());
        if written.is_ok_and(|written| now.duration_since(written).is_ok_and(|age| age > kept_for)) {
            let _ = fs::remove_file(old);
        }
    }
}

/// A file appended to until it's `rotate_at` big, then moved aside as
/// `<name>.1.<ext>`, the one there before to `.2`, and so on up to `keep`;
/// those older than [`KEEP_FOR`] go too. Several processes may append to
/// one, as hooks do: each line is one write.
struct RotatingFile {
    path: PathBuf,
    file: File,
    written: u64,
    rotate_at: u64,
    keep: usize,
}

impl RotatingFile {
    fn open(path: PathBuf, rotate_at: u64, keep: usize) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        drop_old(&path, KEEP_FOR, SystemTime::now());
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let written = file.metadata()?.len();
        Ok(Self { path, file, written, rotate_at, keep })
    }

    fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        if self.written + line.len() as u64 > self.rotate_at {
            self.rotate();
        }
        self.file.write_all(line)?;
        self.written += line.len() as u64;
        Ok(())
    }

    fn rotate(&mut self) {
        let moved = (1..self.keep).rev().try_for_each(|older| {
            let from = rotated(&self.path, older);
            if from.exists() { fs::rename(from, rotated(&self.path, older + 1)) } else { Ok(()) }
        });
        let reopened = moved
            .and_then(|()| fs::rename(&self.path, rotated(&self.path, 1)))
            .and_then(|()| OpenOptions::new().create(true).append(true).open(&self.path));
        match reopened {
            Ok(file) => {
                (self.file, self.written) = (file, 0);
                drop_old(&self.path, KEEP_FOR, SystemTime::now());
            }
            Err(_) => self.rotate_at = self.written + RETRY_AFTER,
        }
    }
}

#[cfg(test)]
mod tests {
    use tracing_subscriber::layer::SubscriberExt;

    use super::*;

    /// Lines logged while `log` runs, through a file layer.
    fn logged(log: impl FnOnce()) -> Vec<Value> {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("daemon.jsonl");
        let layer = JsonLayer::file(path.clone(), 16 << 20, KEEP).expect("opens");
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), log);
        fs::read_to_string(path)
            .expect("reads")
            .lines()
            .map(|line| serde_json::from_str(line).expect("each line is JSON"))
            .collect()
    }

    #[test]
    fn an_event_is_a_line_of_json_with_its_fields_as_they_are() {
        let lines = logged(|| {
            tracing::warn!(side = "agent", ms = 4874_u64, parts = %"tell=4874", ok = true, "an event held its side");
        });
        let [line] = lines.as_slice() else { panic!("one line: {lines:?}") };
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["msg"], "an event held its side");
        assert_eq!(line["side"], "agent");
        assert_eq!(line["ms"], 4874, "a number stays a number");
        assert_eq!(line["ok"], true);
        assert_eq!(line["parts"], "tell=4874");
        assert_eq!(line["pid"], std::process::id());
        let ts = line["ts"].as_str().expect("a time");
        assert!(ts.len() == 24 && ts.ends_with('Z'), "{ts}");
    }

    #[test]
    fn a_field_named_as_a_lines_own_is_kept_beside_it() {
        let lines = logged(|| tracing::info!(level = "high", thread = "01a2", "said"));
        assert_eq!(lines[0]["level"], "INFO");
        assert_eq!(lines[0]["field.level"], "high");
        assert_eq!(lines[0]["thread"], "01a2", "a Silt thread is a field of its own");
        assert!(lines[0]["os_thread"].is_string());
    }

    #[test]
    fn a_full_file_is_rotated_and_only_so_many_are_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("daemon.jsonl");
        let mut file = RotatingFile::open(path.clone(), 10, 2).expect("opens");
        for n in 0..5 {
            file.write_line(format!("line {n}\n").as_bytes()).expect("writes");
        }
        let read = |path: &Path| fs::read_to_string(path).expect("reads");
        assert_eq!(read(&path), "line 4\n");
        assert_eq!(read(&dir.path().join("daemon.1.jsonl")), "line 3\n");
        assert_eq!(read(&dir.path().join("daemon.2.jsonl")), "line 2\n");
        assert!(!dir.path().join("daemon.3.jsonl").exists(), "older files are dropped");
    }

    #[test]
    fn a_reopened_log_goes_on_from_its_size() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("daemon.jsonl");
        RotatingFile::open(path.clone(), 10, 2).expect("opens").write_line(b"12345678\n").expect("writes");
        RotatingFile::open(path.clone(), 10, 2).expect("opens").write_line(b"abc\n").expect("writes");
        assert_eq!(fs::read_to_string(&path).expect("reads"), "abc\n", "the second write didn't fit");
    }

    #[test]
    fn old_files_are_dropped_and_recent_ones_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = dir.path().join("daemon.jsonl");
        for n in 1..=2 {
            fs::write(rotated(&log, n), "x\n").expect("writes");
        }
        let now = SystemTime::now();
        drop_old(&log, KEEP_FOR, now);
        assert!(rotated(&log, 1).exists() && rotated(&log, 2).exists(), "written just now");
        drop_old(&log, KEEP_FOR, now + KEEP_FOR + Duration::from_secs(1));
        assert!(!rotated(&log, 1).exists() && !rotated(&log, 2).exists(), "older than a month");
    }
}

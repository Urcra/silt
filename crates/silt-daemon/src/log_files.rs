//! The daemon's log as kept on disk, read back, and handed on as a report
//! (ADR 0173). Writing it is `silt`'s, which sets up the process's logging;
//! what's here needs no daemon, so a report can be made while one is stuck.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Map, Value};

/// How many files rotated out of the log are kept.
pub const KEEP: usize = 4;

/// A file rotated out longer ago than this is dropped, however few there
/// are: a quiet machine's log would otherwise reach back years.
pub const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// What a daemon in the background writes past its log is moved aside once
/// this big, as it's written to by the OS, not rotated as it's written.
const STDERR_KEEPS: u64 = 1 << 20;

/// How much of what the daemon wrote past its log a report takes, from its
/// end.
const REPORT_STDERR: u64 = 256 << 10;

/// The runs a report holds.
pub const REPORT_RUNS: usize = 3;

pub fn log_path_in(logs: &Path) -> PathBuf {
    logs.join("daemon.jsonl")
}

pub fn stderr_path_in(logs: &Path) -> PathBuf {
    logs.join("daemon.stderr.log")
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

/// The log's files kept in `logs`, oldest first.
pub fn daemon_logs(logs: &Path) -> Vec<PathBuf> {
    let current = log_path_in(logs);
    let mut files: Vec<PathBuf> = (1..=KEEP).rev().map(|n| rotated(&current, n)).filter(|path| path.exists()).collect();
    if current.exists() {
        files.push(current);
    }
    files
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

/// Moves what a daemon wrote past its log aside once it's big, keeping one
/// file of it before, as a daemon is about to be started with it.
pub fn rotate_stderr(logs: &Path) -> io::Result<()> {
    let path = stderr_path_in(logs);
    if fs::metadata(&path).is_ok_and(|metadata| metadata.len() > STDERR_KEEPS) {
        fs::rename(&path, rotated(&path, 1))?;
    }
    Ok(())
}

/// Removes the text log an older Silt wrote in the data dir, which no build
/// writes any more. Whether there was one.
pub fn forget_old_log(data_dir: &Path) -> bool {
    fs::remove_file(data_dir.join("daemon.log")).is_ok()
}

/// The lines of the last `runs` runs of the daemon, oldest first: a run
/// starts at its `daemon starting` line.
pub fn last_runs(lines: &[String], runs: usize) -> &[String] {
    let starts: Vec<usize> = lines.iter().enumerate().filter(|(_, line)| starts_a_run(line)).map(|(at, _)| at).collect();
    let from = starts.get(starts.len().saturating_sub(runs.max(1))).copied().unwrap_or(0);
    &lines[from..]
}

fn starts_a_run(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|value| value["msg"] == "daemon starting")
}

/// Every line of the log's files, oldest first.
pub fn read_lines(logs: &Path) -> io::Result<Vec<String>> {
    let mut lines = Vec::new();
    for file in daemon_logs(logs) {
        lines.extend(fs::read_to_string(file)?.lines().map(str::to_owned));
    }
    Ok(lines)
}

/// A line of the log as text to read: when, how bad, which side, what, and
/// its other fields as `name=value`. A line that isn't JSON, as one written
/// by an older Silt, is shown as it is.
pub fn render(line: &str) -> String {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(line) else {
        return line.to_owned();
    };
    render_fields(&fields)
}

/// The fields a line is rendered from rather than listed.
const RENDERED: [&str; 9] = ["ts", "level", "msg", "target", "side", "pid", "thread", "spans", "backtrace"];

fn render_fields(fields: &Map<String, Value>) -> String {
    let text_of = |name: &str| match fields.get(name) {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    let (ts, level, side) = (text_of("ts"), text_of("level"), text_of("side"));
    let mut text = format!("{} {level:<5} ", ts.replacen('T', " ", 1).trim_end_matches('Z'));
    if !side.is_empty() {
        let _ = write!(text, "[{side}] ");
    }
    text.push_str(&text_of("msg"));
    for (name, value) in fields.iter().filter(|(name, _)| !RENDERED.contains(&name.as_str())) {
        match value {
            // On one line, as an SQL statement a slow query names isn't.
            Value::String(value) if value.contains(char::is_whitespace) => {
                let _ = write!(text, " {name}=\"{}\"", value.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            Value::String(value) => {
                let _ = write!(text, " {name}={value}");
            }
            Value::Null => {}
            value => {
                let _ = write!(text, " {name}={value}");
            }
        }
    }
    if level == "ERROR" || level == "WARN" {
        let _ = write!(text, "  ({})", text_of("target"));
    }
    if let Some(Value::String(backtrace)) = fields.get("backtrace") {
        text.push('\n');
        text.push_str(backtrace);
    }
    text
}

/// Replaces what names the person in a report: the data dir, their home
/// and their user name, as written in text and inside JSON strings.
pub struct Redaction(Vec<(String, &'static str)>);

impl Redaction {
    pub fn new(data_dir: &Path, home: Option<&Path>, user: Option<&str>) -> Self {
        let mut pairs = Vec::new();
        let mut add = |text: String, shown: &'static str| {
            if text.len() > 2 {
                // A JSON string escapes a Windows path's backslashes.
                let escaped = text.replace('\\', "\\\\");
                if escaped != text {
                    pairs.push((escaped, shown));
                }
                pairs.push((text, shown));
            }
        };
        add(data_dir.display().to_string(), "<data>");
        if let Some(home) = home {
            add(home.display().to_string(), "~");
        }
        if let Some(user) = user {
            add(user.to_owned(), "<user>");
        }
        // The longest first, so the data dir inside the home is `<data>`.
        pairs.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
        Self(pairs)
    }

    /// As this person, from the environment.
    pub fn here(data_dir: &Path) -> Self {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from);
        let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).ok();
        Self::new(data_dir, home.as_deref(), user.as_deref())
    }

    pub fn apply(&self, text: &str) -> String {
        self.0.iter().fold(text.to_owned(), |text, (from, to)| text.replace(from.as_str(), to))
    }
}

/// A report written, to hand on.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Report {
    pub path: PathBuf,
    pub bytes: u64,
    pub runs: usize,
}

/// Writes a report on this machine's daemon into `into`, as
/// `silt-report-<when>.zip`: its last `runs` runs as stored and as text,
/// the end of what it wrote past its log, and what the build and the
/// machine are, the person's paths and name replaced.
pub fn write_report(data_dir: &Path, into: &Path, runs: usize, redaction: &Redaction) -> io::Result<Report> {
    let logs = crate::paths::logs_dir_in(data_dir);
    let lines = read_lines(&logs)?;
    let kept = last_runs(&lines, runs);
    let redacted: Vec<String> = kept.iter().map(|line| redaction.apply(line)).collect();
    let started = redacted.iter().filter(|line| starts_a_run(line)).count();

    fs::create_dir_all(into)?;
    let path = into.join(format!("silt-report-{}.zip", stamp(time::OffsetDateTime::now_utc())));
    let mut zip = zip::ZipWriter::new(fs::File::create(&path)?);
    let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut add = |name: &str, text: &str| -> io::Result<()> {
        zip.start_file(name, options).map_err(io::Error::other)?;
        zip.write_all(text.as_bytes())
    };
    add("about.txt", &redaction.apply(&about(data_dir, &logs, started)))?;
    add("daemon.jsonl", &joined(redacted.iter().map(String::as_str)))?;
    add("daemon.txt", &joined(redacted.iter().map(|line| render(line)).collect::<Vec<_>>().iter().map(String::as_str)))?;
    if let Some(stderr) = tail(&stderr_path_in(&logs), REPORT_STDERR)? {
        add("daemon.stderr.log", &redaction.apply(&stderr))?;
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(Report { bytes: fs::metadata(&path)?.len(), path, runs: started })
}

fn joined<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    lines.fold(String::new(), |mut text, line| {
        text.push_str(line);
        text.push('\n');
        text
    })
}

/// What a reader of a report needs first: the build, the machine, the store
/// and its log.
fn about(data_dir: &Path, logs: &Path, runs: usize) -> String {
    let size_mb = |path: &Path| fs::metadata(path).map_or(0, |metadata| metadata.len() >> 20);
    let mut about = String::new();
    let _ = writeln!(about, "Silt report, made by silt {}", silt_update::VERSION);
    let _ = writeln!(about, "os: {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let _ = writeln!(about, "data dir: {}", data_dir.display());
    let _ = writeln!(about, "store: {} MB", size_mb(&data_dir.join("silt.sqlite")));
    let _ = writeln!(about, "a daemon running now: {}", crate::holds_lock(data_dir));
    let _ = writeln!(about, "runs in this report: {runs}");
    for file in daemon_logs(logs) {
        let _ = writeln!(about, "log file: {} ({} MB)", file.display(), size_mb(&file));
    }
    let _ = writeln!(
        about,
        "\nPaths under the data dir, the home directory and the user's name are shown as <data>, ~ and <user>; \
         other paths, as projects' outside the home directory, are left as they are. \
         The log holds paths, thread ids, timings and errors, not what agents said or files' contents."
    );
    about
}

/// The last `at_most` bytes of a file, from a line's start, if it has any.
fn tail(path: &Path, at_most: u64) -> io::Result<Option<String>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let size = file.metadata()?.len();
    if size == 0 {
        return Ok(None);
    }
    file.seek(io::SeekFrom::Start(size.saturating_sub(at_most)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let text = if size > at_most { text.split_once('\n').map_or(&*text, |(_, rest)| rest) } else { &text };
    Ok(Some(text.to_owned()))
}

/// When, as a file name takes it: `20261210-221905`.
fn stamp(at: time::OffsetDateTime) -> String {
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", at.year(), u8::from(at.month()), at.day(), at.hour(), at.minute(), at.second())
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;

    fn line(msg: &str) -> String {
        format!(r#"{{"ts":"2026-12-10T20:00:00.000Z","level":"INFO","target":"t","msg":"{msg}"}}"#)
    }

    #[test]
    fn the_last_runs_start_at_their_first_line() {
        let lines: Vec<String> =
            ["before", "daemon starting", "first", "daemon starting", "second"].iter().map(|msg| line(msg)).collect();
        assert_eq!(last_runs(&lines, 1), &lines[3..]);
        assert_eq!(last_runs(&lines, 2), &lines[1..]);
        assert_eq!(last_runs(&lines, 9), &lines[1..], "never before the first run");
        assert_eq!(last_runs(&lines[..1], 1), &lines[..1], "a log with no start is shown whole");
    }

    #[test]
    fn a_line_reads_as_text() {
        let line = r#"{"ts":"2026-12-10T20:04:14.942Z","level":"WARN","target":"silt_daemon::server","thread":"silt-daemon","pid":7,"msg":"an event held its side","side":"agent","event":"Tick","ms":4874,"parts":"lock=0 tell=4874","loading":null}"#;
        assert_eq!(
            render(line),
            r#"2026-12-10 20:04:14.942 WARN  [agent] an event held its side event=Tick ms=4874 parts="lock=0 tell=4874"  (silt_daemon::server)"#
        );
        assert_eq!(render("plain text from before"), "plain text from before");
        let query = r#"{"ts":"t","level":"WARN","msg":"slow statement","db.statement":"\n\nSELECT a\n   FROM b\n"}"#;
        assert!(render(query).contains(r#"db.statement="SELECT a FROM b""#), "{}", render(query));
    }

    #[test]
    fn a_report_names_no_one() {
        let redaction =
            Redaction::new(Path::new(r"C:\Users\ana\AppData\Local\silt\data"), Some(Path::new(r"C:\Users\ana")), Some("ana"));
        let json = r#"{"data_dir":"C:\\Users\\ana\\AppData\\Local\\silt\\data","repo":"C:\\Users\\ana\\src\\app","who":"ana"}"#;
        assert_eq!(redaction.apply(json), r#"{"data_dir":"<data>","repo":"~\\src\\app","who":"<user>"}"#);
        let unix = Redaction::new(Path::new("/home/ana/.local/share/silt"), Some(Path::new("/home/ana")), Some("ana"));
        assert_eq!(unix.apply("/home/ana/.local/share/silt/logs and /home/ana/src"), "<data>/logs and ~/src");
    }

    #[test]
    fn old_files_are_dropped_and_recent_ones_kept() {
        let dir = tempfile::tempdir().expect("temp dir");
        let log = log_path_in(dir.path());
        for n in 1..=2 {
            fs::write(rotated(&log, n), "x\n").expect("writes");
        }
        let now = SystemTime::now();
        drop_old(&log, KEEP_FOR, now);
        assert_eq!(daemon_logs(dir.path()).len(), 2, "written just now");
        drop_old(&log, KEEP_FOR, now + KEEP_FOR + Duration::from_secs(1));
        assert!(daemon_logs(dir.path()).is_empty(), "older than a month");
    }

    #[test]
    fn what_was_written_past_the_log_is_moved_aside_once_big() {
        let dir = tempfile::tempdir().expect("temp dir");
        let stderr = stderr_path_in(dir.path());
        fs::write(&stderr, "small").expect("writes");
        rotate_stderr(dir.path()).expect("rotates");
        assert!(stderr.exists(), "small enough to keep");
        fs::write(&stderr, vec![b'x'; (STDERR_KEEPS + 1) as usize]).expect("writes");
        rotate_stderr(dir.path()).expect("rotates");
        assert!(!stderr.exists() && rotated(&stderr, 1).exists());
    }

    #[test]
    fn a_report_holds_the_last_runs_as_stored_and_as_text() {
        let data = tempfile::tempdir().expect("temp dir");
        let logs = crate::paths::logs_dir_in(data.path());
        fs::create_dir_all(&logs).expect("logs dir");
        let lines = [
            line("daemon starting"),
            line("one"),
            line("daemon starting"),
            format!(r#"{{"ts":"t","level":"WARN","msg":"at {}"}}"#, data.path().display()),
        ];
        fs::write(log_path_in(&logs), joined(lines.iter().map(String::as_str))).expect("writes");
        fs::write(stderr_path_in(&logs), "thread panicked\n").expect("writes");

        let into = tempfile::tempdir().expect("temp dir");
        let report = write_report(data.path(), into.path(), 1, &Redaction::new(data.path(), None, None)).expect("writes");
        assert_eq!(report.runs, 1);
        let mut zip = zip::ZipArchive::new(fs::File::open(&report.path).expect("opens")).expect("a zip");
        let mut read = |name: &str| {
            let mut text = String::new();
            zip.by_name(name).expect(name).read_to_string(&mut text).expect("reads");
            text
        };
        let stored = read("daemon.jsonl");
        assert_eq!(stored.lines().count(), 2, "the last run alone: {stored}");
        assert!(stored.contains(r#""msg":"at <data>""#), "{stored}");
        assert!(read("daemon.txt").contains("WARN  at <data>"));
        assert_eq!(read("daemon.stderr.log"), "thread panicked\n");
        assert!(read("about.txt").contains("runs in this report: 1"));
    }
}

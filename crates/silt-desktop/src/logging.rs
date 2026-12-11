//! The desktop app's own log (ADR 0173): `logs/desktop.jsonl` in the data
//! dir of the `silt` it runs, beside the daemon's, so one report holds both.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use silt_logging::JsonLayer;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub const FILE: &str = "desktop.jsonl";

const ROTATE_AT: u64 = 4 << 20;
const KEEP: usize = 2;

/// Something that took this long is logged as a warning.
pub const SLOW: Duration = Duration::from_secs(10);

/// How much of a failed program's stderr is kept.
const STDERR_TAIL: usize = 2048;

/// Logs to the log file in `data`, and in a debug build, which keeps its
/// console, as text on stderr too.
pub fn init(data: &Path) {
    let logs = data.join("logs");
    let file = JsonLayer::file(logs.join(FILE), ROTATE_AT, KEEP);
    let failed = file.as_ref().err().map(ToString::to_string);
    let console = cfg!(debug_assertions).then(|| tracing_subscriber::fmt::layer().with_writer(io::stderr));
    let _ = tracing_subscriber::registry().with(filter()).with(file.ok()).with(console).try_init();
    if let Some(error) = failed {
        tracing::warn!(%error, logs = %logs.display(), "the desktop app's log can't be written");
    }
    silt_logging::report_panics();
}

/// `SILT_LOG`'s filter. By default other crates log only warnings, as what
/// Tauri and WebKit say of the pages they load carries the daemon's token.
fn filter() -> EnvFilter {
    EnvFilter::try_from_env("SILT_LOG").unwrap_or_else(|_| "warn,silt_desktop=info".into())
}

/// The data dir of the `silt` this app runs, which shares its environment:
/// `$SILT_HOME`, else on Windows `%LOCALAPPDATA%\silt\data`, else
/// `$XDG_DATA_HOME/silt`, else `~/.local/share/silt`. The same rule as
/// `silt_os::data_dir`, which this app doesn't link.
pub fn data_dir(var: impl Fn(&str) -> Option<OsString>, windows: bool) -> PathBuf {
    if let Some(home) = var("SILT_HOME") {
        return PathBuf::from(home);
    }
    if windows && let Some(local) = var("LOCALAPPDATA") {
        return PathBuf::from(local).join("silt").join("data");
    }
    if let Some(data) = var("XDG_DATA_HOME") {
        return PathBuf::from(data).join("silt");
    }
    let set = |name: &str| var(name).filter(|value| !value.is_empty());
    let home = set("HOME").or_else(|| if windows { set("USERPROFILE") } else { None });
    home.map_or_else(|| PathBuf::from("."), PathBuf::from).join(".local").join("share").join("silt")
}

/// The end of what a program said on stderr, at most `STDERR_TAIL` bytes
/// of it, from a whole character on.
pub fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim_end();
    let mut from = text.len().saturating_sub(STDERR_TAIL);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    text[from..].trim_start().to_owned()
}

/// What's failing, and why, so a retry that fails the same way, as the app
/// tries every few seconds, isn't logged again.
#[derive(Default)]
pub struct Failing(Mutex<BTreeMap<String, String>>);

impl Failing {
    pub const fn new() -> Self {
        Self(Mutex::new(BTreeMap::new()))
    }

    /// Notes that `what` failed for `why`, and whether that's news: it
    /// didn't fail last time, or failed otherwise.
    pub fn is_news(&self, what: &str, why: &str) -> bool {
        self.0.lock().expect("lock").insert(what.to_owned(), why.to_owned()).as_deref() != Some(why)
    }

    /// Notes that `what` worked, and whether it had been failing.
    pub fn recovered(&self, what: &str) -> bool {
        self.0.lock().expect("lock").remove(what).is_some()
    }
}

/// Logs that something took `$took`, as its `ms`: at `info`, or at `warn`
/// from [`SLOW`] on.
macro_rules! took {
    ($took:expr, $($rest:tt)+) => {{
        let took: std::time::Duration = $took;
        if took >= $crate::logging::SLOW {
            tracing::warn!(ms = took.as_millis(), $($rest)+)
        } else {
            tracing::info!(ms = took.as_millis(), $($rest)+)
        }
    }};
}
pub(crate) use took;

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn dir_with(vars: &[(&str, &str)], windows: bool) -> PathBuf {
        let vars: HashMap<&str, OsString> = vars.iter().map(|(name, value)| (*name, OsString::from(value))).collect();
        data_dir(|name| vars.get(name).cloned(), windows)
    }

    #[test]
    fn the_data_dir_is_the_one_silt_uses() {
        let all = [("SILT_HOME", "/s"), ("LOCALAPPDATA", "/l"), ("XDG_DATA_HOME", "/x"), ("HOME", "/h"), ("USERPROFILE", "/u")];
        assert_eq!(dir_with(&all, true), PathBuf::from("/s"));
        assert_eq!(dir_with(&all[1..], true), PathBuf::from("/l").join("silt").join("data"));
        assert_eq!(dir_with(&all[1..], false), PathBuf::from("/x").join("silt"), "LOCALAPPDATA is Windows' only");
        assert_eq!(dir_with(&all[2..], true), PathBuf::from("/x").join("silt"));
        let share = |home: &str| PathBuf::from(home).join(".local").join("share").join("silt");
        assert_eq!(dir_with(&all[3..], true), share("/h"));
        assert_eq!(dir_with(&[("HOME", ""), ("USERPROFILE", "/u")], true), share("/u"));
        assert_eq!(dir_with(&[("USERPROFILE", "/u")], false), share("."), "USERPROFILE is Windows' only");
        assert_eq!(dir_with(&[], false), share("."));
    }

    #[test]
    fn a_failure_is_news_until_it_repeats() {
        let failing = Failing::new();
        assert!(failing.is_news("wsl:Ubuntu", "no silt"));
        assert!(!failing.is_news("wsl:Ubuntu", "no silt"));
        assert!(failing.is_news("native", "no silt"), "each its own");
        assert!(failing.is_news("wsl:Ubuntu", "WSL couldn't start it"), "failing otherwise");
        assert!(failing.recovered("wsl:Ubuntu"));
        assert!(!failing.recovered("wsl:Ubuntu"));
        assert!(failing.is_news("wsl:Ubuntu", "WSL couldn't start it"), "failing again after it worked");
    }

    #[test]
    fn only_the_end_of_stderr_is_kept() {
        assert_eq!(stderr_tail(b"silt: no daemon\n\n"), "silt: no daemon");
        let long = format!("{}\nthe end\n", "x".repeat(5000));
        let tail = stderr_tail(long.as_bytes());
        assert_eq!(tail.len(), STDERR_TAIL);
        assert!(tail.ends_with("x\nthe end"));
        let tail = stderr_tail("€".repeat(1000).as_bytes());
        assert_eq!(tail.len(), STDERR_TAIL - 2);
        assert!(tail.chars().all(|char| char == '€'), "cut at a whole character");
        assert_eq!(stderr_tail(&[0xff, b'a']), "\u{fffd}a");
    }
}

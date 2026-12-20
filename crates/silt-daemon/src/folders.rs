//! Folders granted to a thread's agents (ADR 0102), kept in
//! `reach/<thread>.json`: each for the run that asked or for the thread on
//! this machine. A grant reaches the agent when its turn ends: Silt starts
//! its sandbox again with the folder and resumes its session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use silt_workspace::Reach;

use crate::CoreError;

/// Who a folder is granted to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "for")]
pub enum FolderScope {
    /// The run whose token hashes to `run`, in hex.
    Run { run: String },
    /// The thread on this machine, until `until_ms` if set.
    Thread {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until_ms: Option<i64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderGrant {
    /// Where it really is, every link followed.
    pub path: String,
    pub writable: bool,
    pub scope: FolderScope,
    pub granted_ms: i64,
}

/// A port on this machine's `localhost` granted to a thread's agents, or
/// local servers when `port` is unset (ADR 0234).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortGrant {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub scope: FolderScope,
    pub granted_ms: i64,
}

/// The ports on this machine's `localhost` a run reaches beyond its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ports {
    pub ports: BTreeSet<u16>,
    /// Every port but those listening as it starts, well-known services'
    /// and Silt's own.
    pub local_servers: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Kept {
    #[serde(default)]
    grants: Vec<FolderGrant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ports: Vec<PortGrant>,
    /// What the thread's agent reaches changed since it started.
    #[serde(default)]
    pending: bool,
    /// When a terminal's agent's turn ended with a change pending: the
    /// terminal restarts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restart_ms: Option<i64>,
}

fn file(data_dir: &Path, thread: &str) -> Result<PathBuf, CoreError> {
    if thread.is_empty() || !thread.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(CoreError::Invalid(format!("no thread {thread}")));
    }
    Ok(data_dir.join("reach").join(format!("{thread}.json")))
}

fn read(data_dir: &Path, thread: &str) -> Kept {
    file(data_dir, thread)
        .ok()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write(data_dir: &Path, thread: &str, kept: &Kept) -> Result<(), CoreError> {
    let path = file(data_dir, thread)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, serde_json::to_vec_pretty(kept).map_err(std::io::Error::other)?)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

fn change(data_dir: &Path, thread: &str, changed: impl FnOnce(&mut Kept)) -> Result<(), CoreError> {
    let mut kept = read(data_dir, thread);
    changed(&mut kept);
    write(data_dir, thread, &kept)
}

/// How a run is named in its grants: its token's hash, in hex.
pub fn run_id(hash: &[u8]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The run id of the run holding `token`.
pub fn run_of_token(token: &str) -> String {
    run_id(blake3::hash(token.as_bytes()).as_bytes())
}

/// Keeps `grant`; the thread's agent gets it at the end of its turn.
pub fn record(data_dir: &Path, thread: &str, grant: FolderGrant) -> Result<(), CoreError> {
    change(data_dir, thread, |kept| {
        kept.grants.retain(|other| !(other.path == grant.path && other.scope == grant.scope));
        kept.grants.push(grant);
        kept.pending = true;
    })
}

/// Ends the thread's grants of `path`; its agent loses it at the end of
/// its turn. Answers whether there was one.
pub fn revoke(data_dir: &Path, thread: &str, path: &str) -> Result<bool, CoreError> {
    let mut found = false;
    change(data_dir, thread, |kept| {
        let before = kept.grants.len();
        kept.grants.retain(|grant| grant.path != path);
        found = kept.grants.len() != before;
        kept.pending |= found;
    })?;
    Ok(found)
}

/// Keeps `grant`; the thread's agent gets it at the end of its turn.
pub fn record_port(data_dir: &Path, thread: &str, grant: PortGrant) -> Result<(), CoreError> {
    change(data_dir, thread, |kept| {
        kept.ports.retain(|other| !(other.port == grant.port && other.scope == grant.scope));
        kept.ports.push(grant);
        kept.pending = true;
    })
}

fn in_force(scope: &FolderScope, run: Option<&str>, now_ms: i64) -> bool {
    match scope {
        FolderScope::Run { run: of } => run == Some(of.as_str()),
        FolderScope::Thread { until_ms } => until_ms.is_none_or(|until| until > now_ms),
    }
}

/// The folders granted to the run whose token hashes to `run`, in force at
/// `now_ms`, each writable if any of its grants is.
pub fn granted(data_dir: &Path, thread: &str, run: Option<&str>, now_ms: i64) -> BTreeMap<String, bool> {
    let mut folders = BTreeMap::new();
    for grant in read(data_dir, thread).grants {
        if in_force(&grant.scope, run, now_ms) {
            *folders.entry(grant.path).or_insert(false) |= grant.writable;
        }
    }
    folders
}

/// The ports granted to the run whose token hashes to `run`, in force at
/// `now_ms`.
pub fn granted_ports(data_dir: &Path, thread: &str, run: Option<&str>, now_ms: i64) -> Ports {
    let mut granted = Ports::default();
    for grant in read(data_dir, thread).ports.into_iter().filter(|grant| in_force(&grant.scope, run, now_ms)) {
        match grant.port {
            Some(port) => {
                granted.ports.insert(port);
            }
            None => granted.local_servers = true,
        }
    }
    granted
}

/// `granted` less what the rules in force refuse now: a port an org's rule
/// made never since it was granted.
pub fn ports_still_allowed(mut granted: Ports, policy: Option<&silt_workspace::Policy>) -> Ports {
    let Some(policy) = policy else { return granted };
    let never = |port| policy.port_verdict(port).answer == silt_workspace::FolderAnswer::Never;
    granted.ports.retain(|port| !never(Some(*port)));
    granted.local_servers &= !never(None);
    granted
}

/// `granted` less what the rules in force refuse now: a folder an org's
/// rule made never since it was granted, or one Silt won't hand over.
pub fn still_allowed(
    granted: BTreeMap<String, bool>,
    policy: Option<&silt_workspace::Policy>,
    data_dir: &Path,
) -> BTreeMap<String, bool> {
    let home = silt_os::home_dir();
    granted
        .into_iter()
        .filter(|(path, writable)| {
            let dir = crate::sandbox::extra_dir(path, *writable, home.as_deref());
            if crate::sandbox::folder_refusal(data_dir, &dir).is_some() {
                return false;
            }
            policy.is_none_or(|policy| {
                let resolve = |root: &str| silt_os::canonicalize(&silt_workspace::expand_home(root, home.as_deref())).ok();
                policy.folder_verdict(Path::new(path), *writable, resolve).answer != silt_workspace::FolderAnswer::Never
            })
        })
        .collect()
}

/// Every grant the thread has, for its Access tab.
pub fn grants(data_dir: &Path, thread: &str) -> Vec<FolderGrant> {
    read(data_dir, thread).grants
}

/// `reach` with the folders and ports granted to the run added: what its
/// sandbox is made with at a start or a restart.
pub fn widened(mut reach: Reach, granted: &BTreeMap<String, bool>, ports: &Ports) -> Reach {
    for (path, writable) in granted {
        *reach.paths.entry(path.clone()).or_insert(false) |= *writable;
    }
    for port in &ports.ports {
        if !reach.ports.contains(port) {
            reach.ports.push(*port);
        }
    }
    reach.local_servers |= ports.local_servers;
    reach
}

/// Whether what the thread's agent reaches changed since it started, and
/// takes the change as seen: the caller restarts it.
pub fn take_pending(data_dir: &Path, thread: &str) -> bool {
    let kept = read(data_dir, thread);
    if !kept.pending {
        return false;
    }
    change(data_dir, thread, |kept| kept.pending = false).is_ok()
}

/// The thread's agent's turn ended: one a terminal runs is restarted there
/// if what it reaches changed.
pub fn turn_ended(data_dir: &Path, thread: &str, now_ms: i64) -> Result<(), CoreError> {
    if !read(data_dir, thread).pending {
        return Ok(());
    }
    change(data_dir, thread, |kept| {
        kept.pending = false;
        kept.restart_ms = Some(now_ms);
    })
}

/// Whether a terminal that started its agent at `started_ms` should now
/// restart it, taking the request.
pub fn take_restart(data_dir: &Path, thread: &str, started_ms: i64) -> bool {
    let kept = read(data_dir, thread);
    match kept.restart_ms {
        Some(asked) if asked >= started_ms => change(data_dir, thread, |kept| kept.restart_ms = None).is_ok(),
        _ => false,
    }
}

/// What the agent is told when its session resumes with `added` and
/// without `removed`, and with the ports `after` rather than `before`; it
/// goes as Silt's [`silt_agents::notice`].
pub fn resume_note(added: &BTreeMap<String, bool>, removed: &[String], before: &Ports, after: &Ports) -> String {
    let mut said = Vec::new();
    if !added.is_empty() {
        said.push("It answers your folder request.".to_owned());
    }
    for (path, writable) in added {
        let access = if *writable { "read and write" } else { "read-only" };
        said.push(format!("{path} is now in your sandbox, {access}, at that path."));
    }
    for path in removed {
        said.push(format!("{path} was taken back and isn't in your sandbox any more."));
    }
    let new_ports: Vec<String> = after.ports.difference(&before.ports).map(|port| format!("localhost:{port}")).collect();
    if !new_ports.is_empty() || (after.local_servers && !before.local_servers) {
        said.push("It answers your port request.".to_owned());
    }
    if !new_ports.is_empty() {
        said.push(format!("You can now connect to {}.", new_ports.join(", ")));
    }
    if after.local_servers && !before.local_servers {
        said.push(
            "You can now connect to servers you start on localhost, but not to those that were already running, \
             well-known services' or Silt's own. Start the servers you need again: the restart stopped them."
                .to_owned(),
        );
    }
    for port in before.ports.difference(&after.ports) {
        said.push(format!("localhost:{port} was taken back."));
    }
    if before.local_servers && !after.local_servers {
        said.push("Local servers were taken back.".to_owned());
    }
    said.push("You were restarted for this; carry on where you left off.".to_owned());
    said.join(" ")
}

/// What `after` has that `before` hasn't, and what it lost.
pub fn difference(before: &BTreeMap<String, bool>, after: &BTreeMap<String, bool>) -> (BTreeMap<String, bool>, Vec<String>) {
    let added = after
        .iter()
        .filter(|(path, writable)| before.get(*path) != Some(writable))
        .map(|(path, writable)| (path.clone(), *writable))
        .collect();
    let removed = before.keys().filter(|path| !after.contains_key(*path)).cloned().collect();
    (added, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grant(path: &str, writable: bool, scope: FolderScope) -> FolderGrant {
        FolderGrant { path: path.into(), writable, scope, granted_ms: 1 }
    }

    #[test]
    fn a_run_s_grant_is_its_own_and_a_thread_s_lasts() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        record(data, "t1", grant("/src/lib", false, FolderScope::Run { run: "aa".into() })).unwrap();
        record(data, "t1", grant("/src/data", true, FolderScope::Thread { until_ms: Some(100) })).unwrap();
        assert_eq!(granted(data, "t1", Some("aa"), 10).len(), 2);
        assert_eq!(granted(data, "t1", Some("bb"), 10), BTreeMap::from([("/src/data".into(), true)]));
        assert!(granted(data, "t1", Some("bb"), 100).is_empty(), "expired");
        assert!(granted(data, "t2", Some("aa"), 10).is_empty());
        assert!(file(data, "../x").is_err());
    }

    #[test]
    fn a_terminal_restarts_once_its_turn_ends_with_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        turn_ended(data, "t1", 5).unwrap();
        assert!(!take_restart(data, "t1", 0), "nothing changed");
        record(data, "t1", grant("/src/lib", false, FolderScope::Thread { until_ms: None })).unwrap();
        assert!(!take_restart(data, "t1", 0), "not before the turn ends");
        turn_ended(data, "t1", 5).unwrap();
        assert!(!take_restart(data, "t1", 6), "asked of an earlier start");
        turn_ended(data, "t1", 5).unwrap();
        assert!(revoke(data, "t1", "/src/lib").unwrap());
        turn_ended(data, "t1", 7).unwrap();
        assert!(take_restart(data, "t1", 6));
        assert!(!take_restart(data, "t1", 6), "taken");
    }

    #[test]
    fn a_grant_the_rules_now_refuse_is_dropped_at_the_next_start() {
        let data = tempfile::tempdir().unwrap();
        let mine = tempfile::tempdir().unwrap();
        let root = silt_os::canonicalize(mine.path()).unwrap();
        let (kept, refused) = (root.join("kept"), root.join("refused"));
        std::fs::create_dir_all(&kept).unwrap();
        std::fs::create_dir_all(&refused).unwrap();
        let granted =
            BTreeMap::from([(kept.to_string_lossy().into_owned(), false), (refused.to_string_lossy().into_owned(), false)]);
        let org = silt_workspace::Policy {
            folders: vec![silt_workspace::FolderRule::parse(&format!("{}:never", refused.display())).unwrap()],
            ..silt_workspace::Policy::default()
        };
        let mine = silt_workspace::Policy::default().stricter(&org);
        let left = still_allowed(granted.clone(), Some(&mine), data.path());
        assert_eq!(left.keys().cloned().collect::<Vec<_>>(), [kept.to_string_lossy().into_owned()]);
        let home = silt_os::home_dir().unwrap().to_string_lossy().into_owned();
        assert!(still_allowed(BTreeMap::from([(home, false)]), None, data.path()).is_empty(), "never the home folder");
        assert_eq!(still_allowed(granted, None, data.path()).len(), 2);
    }

    #[test]
    fn the_agent_is_told_what_changed() {
        let before = BTreeMap::from([("/a".to_owned(), false), ("/b".to_owned(), false)]);
        let after = BTreeMap::from([("/a".to_owned(), true), ("/c".to_owned(), false)]);
        let (added, removed) = difference(&before, &after);
        assert_eq!(added.keys().collect::<Vec<_>>(), ["/a", "/c"]);
        assert_eq!(removed, ["/b"]);
        let none = Ports::default();
        let note = resume_note(&added, &removed, &none, &none);
        assert!(note.contains("/a is now in your sandbox, read and write") && note.contains("/b was taken back"), "{note}");
        assert!(!note.contains("port request"), "{note}");
        let told = silt_agents::notice(&note);
        assert!(told.contains("from Silt, not from the user") && told.contains("answers your folder request"), "{told}");
        assert_eq!(silt_agents::Entry::user(told), silt_agents::Entry::Notice { text: note });

        let before = Ports { ports: [6379].into(), local_servers: false };
        let after = Ports { ports: [5432].into(), local_servers: true };
        let note = resume_note(&BTreeMap::new(), &[], &before, &after);
        assert!(note.contains("answers your port request") && note.contains("connect to localhost:5432"), "{note}");
        assert!(note.contains("Start the servers you need again") && note.contains("localhost:6379 was taken back"), "{note}");
    }

    fn port(port: Option<u16>, scope: FolderScope) -> PortGrant {
        PortGrant { port, scope, granted_ms: 1 }
    }

    #[test]
    fn ports_are_granted_like_folders_and_widen_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        record_port(data, "t1", port(Some(5432), FolderScope::Run { run: "aa".into() })).unwrap();
        record_port(data, "t1", port(None, FolderScope::Thread { until_ms: Some(100) })).unwrap();
        assert!(take_pending(data, "t1"), "the agent restarts with them");
        assert_eq!(granted_ports(data, "t1", Some("aa"), 10), Ports { ports: [5432].into(), local_servers: true });
        assert_eq!(granted_ports(data, "t1", Some("bb"), 10), Ports { ports: BTreeSet::new(), local_servers: true });
        assert_eq!(granted_ports(data, "t1", Some("bb"), 100), Ports::default(), "expired");
        assert!(granted(data, "t1", Some("aa"), 10).is_empty(), "ports aren't folders");

        let org = silt_workspace::Policy {
            port_rules: vec![silt_workspace::PortRule::parse("local-servers:never").unwrap()],
            ..silt_workspace::Policy::default()
        };
        let mine = silt_workspace::Policy::default().stricter(&org);
        let left = ports_still_allowed(granted_ports(data, "t1", Some("aa"), 10), Some(&mine));
        assert_eq!(left, Ports { ports: [5432].into(), local_servers: false }, "a rule made never since drops it");

        let reach = silt_workspace::Reach { ports: vec![8080], ..silt_workspace::Reach::default() };
        let wide = widened(reach, &BTreeMap::new(), &Ports { ports: [8080, 5432].into(), local_servers: true });
        assert_eq!(wide.ports, [8080, 5432]);
        assert!(wide.local_servers);
    }
}

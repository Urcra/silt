//! macOS's sandbox (ADR 0093): a Seatbelt profile from the same plan
//! bubblewrap builds a root from. Seatbelt can't give the run a root of its
//! own, so the profile denies reading the home folder and Silt's data, then
//! allows back what the plan mounts; later rules win, as later mounts do.
//! Without a network namespace, "full internet" leaves only through Silt's
//! gateway, on a port of this machine's loopback.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::reach::Network;
use crate::sandbox::{MountKind, SandboxPlan};

/// What the profile needs beyond the plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeatbeltPaths {
    /// The person's home folder, unreadable but for what the plan mounts.
    pub home: Option<PathBuf>,
    /// The folder of everyone's homes, `/Users`.
    pub homes: Option<PathBuf>,
    /// The run's writable folder, containing its sandbox plan.
    pub scratch: Option<PathBuf>,
}

/// SBPL's string: quoted, with its own escapes.
fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// What every process needs to start and run: its own processes, the
/// system's services, terminals and the null device.
const BASE: &str = r#"(version 1)
(deny default)
(allow process-exec process-fork)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow user-preference-read)
(allow mach-lookup)
(allow ipc-posix-shm-read* ipc-posix-shm-write-data ipc-posix-sem)
(allow iokit-open)
(allow pseudo-tty)
(allow file-ioctl)
(allow file-write*
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/tty")
  (literal "/dev/ptmx")
  (literal "/dev/dtracehelper")
  (regex #"^/dev/ttys[0-9]+$")
  (regex #"^/dev/fd/[0-9]+$"))
"#;

/// What a run reads of the machine where reads are restricted to it and the
/// plan's mounts (ADR 0234): macOS itself, Apple's developer tools that
/// `/usr/bin/git` and `cc` hand over to, and the frameworks installers put in
/// `/Library`.
const SYSTEM_READS: &str = r#";; dyld reads the root directory itself even when all libraries are in /System.
(allow file-read-data (literal "/"))
;; A path through `/var`, `/tmp` or `/etc`, links into `/private`, is refused
;; unless the link itself can be read, even when what it leads to is mounted.
(allow file-read-metadata (literal "/var") (literal "/tmp") (literal "/etc"))
;; `realpath` stats each folder above what it resolves.
(allow file-read-metadata (literal "/Library") (literal "/Applications") (literal "/private") (literal "/private/var") (literal "/private/var/db"))
(allow file-read* (subpath "/System") (subpath "/Library/Apple"))
(allow file-read* (subpath "/Library/Developer") (literal "/private/var/db/xcode_select_link"))
(allow file-read* (regex #"^/Applications/Xcode[^/]*\.app(/|$)"))
(allow file-read* (subpath "/Library/Frameworks") (subpath "/Library/Java"))
(allow file-read* (subpath "/private/var/select") (subpath "/private/var/db/timezone"))
(allow file-read* (literal "/dev/null") (literal "/dev/zero") (literal "/dev/urandom") (literal "/dev/random"))
(allow file-read* (literal "/dev/tty") (literal "/dev/ptmx") (literal "/dev/dtracehelper"))
(allow file-read* (regex #"^/dev/ttys[0-9]+$") (regex #"^/dev/fd/[0-9]+$"))
"#;

/// The profile for `plan`.
pub fn profile(plan: &SandboxPlan, paths: &SeatbeltPaths) -> String {
    let mut out = String::from(BASE);
    if plan.restrict_seatbelt_reads {
        out.push_str(SYSTEM_READS);
    } else {
        out.push_str("(allow file-read*)\n");
    }
    // Like the empty root bubblewrap starts from: nobody's home folder, and
    // the person's least of all, is read but for what the plan names.
    for hidden in [&paths.homes, &paths.home].into_iter().flatten() {
        let _ = writeln!(out, "(deny file-read* file-write* (subpath {}))", quoted(hidden));
    }
    for mount in &plan.mounts {
        let path = quoted(&mount.path);
        match mount.kind {
            MountKind::ReadOnly => {
                let _ = writeln!(out, "(allow file-read* (subpath {path}))");
                let _ = writeln!(out, "(deny file-write* (subpath {path}))");
            }
            MountKind::ReadWrite => {
                let _ = writeln!(out, "(allow file-read* file-write* (subpath {path}))");
                if mount.path.ends_with(".git") {
                    // Pin the directory entry, not the index and objects Git writes inside it.
                    let _ = writeln!(out, "(deny file-write* (literal {path}))");
                }
            }
            MountKind::Device => {
                let _ = writeln!(out, "(allow file-read* file-write* file-ioctl (literal {path}))");
            }
            // The machine's own `/tmp` can't be swapped for an empty one:
            // the run gets `TMPDIR` in its scratch instead.
            MountKind::Tmpfs => {}
            MountKind::Hide => {
                let _ = writeln!(out, "(deny file-read* file-write* (subpath {path}))");
            }
        }
    }
    // Git stats its working tree's ancestors and Node does the same for
    // modules in scratch; a tool making its cache, such as pip's in
    // `~/Library/Caches`, stats the folders above it first. None needs
    // directory listings or siblings.
    let shown = plan.mounts.iter().filter(|mount| mount.kind != MountKind::Hide).map(|mount| mount.path.as_path());
    let parents: std::collections::BTreeSet<&Path> = [plan.cwd.as_path()]
        .into_iter()
        .chain(paths.scratch.as_deref())
        .chain(shown)
        .flat_map(|path| path.ancestors().skip(1))
        .collect();
    for parent in parents {
        let _ = writeln!(out, "(allow file-read-metadata (literal {}))", quoted(parent));
    }
    out.push_str(&network(plan));
    out
}

/// Services that answer whoever connects on this machine, or trust local
/// connections, kept closed to a run that may reach local servers even when
/// they weren't running as it started: databases, queues, search, caches,
/// local models and container engines.
const WELL_KNOWN_SERVICES: [u16; 22] = [
    1433, 1521, 2375, 2376, 3306, 4222, 5432, 5672, 5984, 6379, 6443, 7474, 7687, 8086, 8500, 9042, 9200, 9300, 11211, 11434,
    15672, 27017,
];

fn network(plan: &SandboxPlan) -> String {
    let mut out = String::new();
    for socket in &plan.sockets {
        let _ = writeln!(out, "(allow network-outbound (remote unix-socket (path-literal {})))", quoted(socket));
    }
    match plan.network {
        Network::None => {}
        Network::Gateway | Network::Full => {
            // Its own servers, such as a test's, on its loopback; reaching
            // this machine's others stays refused unless it may reach local
            // servers, and even then not those that were already there.
            out.push_str("(allow network-bind network-inbound (local ip \"localhost:*\"))\n");
            if plan.local_servers {
                out.push_str("(allow network-outbound (remote ip \"localhost:*\"))\n");
                let closed: std::collections::BTreeSet<u16> =
                    plan.listening.iter().chain(&WELL_KNOWN_SERVICES).copied().collect();
                for port in closed {
                    let _ = writeln!(out, "(deny network-outbound (remote ip \"localhost:{port}\"))");
                }
            }
            if let Some(port) = plan.gateway_port {
                let _ = writeln!(out, "(allow network-outbound (remote ip \"localhost:{port}\"))");
            }
            for port in &plan.ports {
                let _ = writeln!(out, "(allow network-outbound (remote ip \"localhost:{port}\"))");
            }
        }
        Network::Host => out.push_str("(allow network*)\n"),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reach::Reach;
    use crate::sandbox::{RunPaths, plan};

    fn run() -> (SandboxPlan, SeatbeltPaths) {
        let home = PathBuf::from("/Users/ada");
        let paths = RunPaths {
            home: Some(home.clone()),
            checkout: home.join("src/app"),
            agent_homes: vec![home.join(".claude")],
            silt: "/usr/local/bin/silt".into(),
            data_dir: Some(home.join("Library/Application Support/silt")),
            scratch: home.join("Library/Application Support/silt/runs/r1"),
            run_socket: Some(home.join("Library/Application Support/silt/agents.sock")),
            ..RunPaths::default()
        };
        let mut plan = plan(&paths, &Reach::default());
        plan.gateway_port = Some(41234);
        (plan, SeatbeltPaths { home: Some(home), homes: Some("/Users".into()), scratch: Some(paths.scratch) })
    }

    /// The rule that decides `path` for `operation`: Seatbelt's last match.
    fn decides(profile: &str, operation: &str, path: &str) -> Option<bool> {
        let mut decided = None;
        for line in profile.lines() {
            let allow = line.starts_with("(allow ");
            if !(allow || line.starts_with("(deny ")) || !line.contains(operation) {
                continue;
            }
            let matches = ["subpath", "literal"].iter().any(|kind| {
                line.split(&format!("({kind} \"")).skip(1).any(|rest| {
                    let target = rest.split('"').next().unwrap_or_default();
                    if *kind == "subpath" { Path::new(path).starts_with(target) } else { path == target }
                })
            });
            let everything = line == format!("(allow {operation})") || line.starts_with(&format!("(allow {operation})"));
            if matches || everything {
                decided = Some(allow);
            }
        }
        decided
    }

    // Seatbelt runs only on macOS; elsewhere the plan joins `.git` with the host's separator.
    #[cfg(unix)]
    #[test]
    fn the_home_is_closed_but_for_what_the_plan_mounts() {
        let (plan, paths) = run();
        let profile = profile(&plan, &paths);
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/.ssh/id_ed25519"), Some(false));
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/Documents/taxes.pdf"), Some(false));
        assert_eq!(decides(&profile, "file-read*", "/Users/bob/notes"), Some(false));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/src/app/main.rs"), Some(true));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/src/app/.git"), Some(false));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/src/app/.git/index.lock"), Some(true));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/src/app/.git/config"), Some(false));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/src/app/.git/hooks/pre-commit"), Some(false));
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/Library/Application Support/silt/silt.sqlite"), Some(false));
        assert_eq!(decides(&profile, "file-read-metadata", "/Users/ada/Library/Application Support/silt/runs"), Some(true));
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/Library/Application Support/silt/runs"), Some(false));
        assert_eq!(decides(&profile, "file-read-metadata", "/Users/ada/Library/Application Support/silt/runs/r2"), None);
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/Library/Application Support/silt/runs/r1/tmp/x"), Some(true));
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/.cargo/bin/cargo"), Some(true));
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/.cargo/bin/cargo"), Some(false));
        assert_eq!(decides(&profile, "file-read*", "/usr/bin/git"), Some(true));
        assert_eq!(decides(&profile, "file-write*", "/usr/bin/git"), Some(false));
        assert_eq!(decides(&profile, "file-write*", "/Applications/x"), None, "denied by default");
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/Library/Caches/pip/http/x"), Some(true), "macOS's own caches");
        assert_eq!(decides(&profile, "file-write*", "/Users/ada/Library/Caches/go-build/00/x"), Some(true));
        assert_eq!(decides(&profile, "file-read-metadata", "/Users/ada/Library/Caches"), Some(true), "made by the tool");
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/Library/Caches"), Some(false), "but not listed");
        assert_eq!(
            decides(&profile, "file-read*", "/Users/ada/Library/Caches/com.apple.Safari/x"),
            Some(false),
            "others' caches"
        );
    }

    #[test]
    fn a_restricted_profile_leaves_unmounted_files_closed() {
        let (mut plan, paths) = run();
        plan.restrict_seatbelt_reads = true;
        let profile = profile(&plan, &paths);
        assert_eq!(decides(&profile, "file-read*", "/private/tmp/another-process/file"), None);
        for link in ["/var", "/tmp", "/etc"] {
            assert_eq!(decides(&profile, "file-read-metadata", link), Some(true), "{link}");
        }
        assert_eq!(decides(&profile, "file-read*", "/var/db/x"), None);
        assert_eq!(decides(&profile, "file-read*", "/Library/Developer/CommandLineTools/usr/bin/git"), Some(true), "Apple's git");
        assert_eq!(decides(&profile, "file-read*", "/private/var/select/sh"), Some(true), "what /bin/sh runs");
        assert_eq!(decides(&profile, "file-read-metadata", "/Library"), Some(true), "realpath's walk");
        assert_eq!(decides(&profile, "file-read*", "/Library"), None, "but not listed");
        assert_eq!(decides(&profile, "file-read*", "/Library/Preferences/com.example.plist"), None);
        assert_eq!(decides(&profile, "file-read*", "/Volumes/Backup/x"), None);
        assert_eq!(decides(&profile, "file-read*", "/Users/Shared/x"), Some(false));
        assert_eq!(decides(&profile, "file-read*", "/usr/bin/git"), Some(true));
        assert_eq!(decides(&profile, "file-read*", "/Users/ada/src/app/main.rs"), Some(true));
    }

    #[test]
    fn full_internet_leaves_through_the_gateway_only() {
        let (plan, paths) = run();
        let profile = profile(&plan, &paths);
        assert!(profile.contains("(allow network-outbound (remote ip \"localhost:41234\"))"));
        assert!(!profile.contains("(allow network*)"));
        assert!(profile.contains("agents.sock"));
        let host = SandboxPlan { network: Network::Host, ..plan.clone() };
        assert!(super::profile(&host, &paths).contains("(allow network*)"));
        let none = SandboxPlan { network: Network::None, ..plan };
        assert!(!super::profile(&none, &paths).contains("localhost:41234"));
    }

    #[test]
    fn local_servers_reach_every_port_but_those_already_there_and_well_known_ones() {
        let (plan, paths) = run();
        let any_port = "(allow network-outbound (remote ip \"localhost:*\"))";
        assert!(!profile(&plan, &paths).contains(any_port), "only where granted");
        let granted = SandboxPlan { local_servers: true, listening: vec![8080, 41234, 60290], ports: vec![8080], ..plan };
        let profile = profile(&granted, &paths);
        let lines: Vec<&str> = profile.lines().collect();
        let rule = |port: u16| lines.iter().rposition(|line| line.contains(&format!("\"localhost:{port}\"")));
        let allowed = |port: u16| rule(port).is_some_and(|at| lines[at].starts_with("(allow"));
        let any = lines.iter().position(|line| *line == any_port).expect("every port");
        for port in [60290, 5432, 6379, 11434] {
            assert!(rule(port).is_some_and(|at| at > any) && !allowed(port), "closed: {port}");
        }
        assert!(allowed(41234), "the gateway's own port, listening as the run starts");
        assert!(allowed(8080), "a port granted on its own beats the broad grant's refusal");
        let none = super::profile(&SandboxPlan { network: Network::None, ..granted }, &paths);
        assert!(!none.contains(any_port), "no network stays none");
    }

    #[test]
    fn a_path_cannot_break_out_of_its_string() {
        assert_eq!(quoted(Path::new("/a\"b\\c")), "\"/a\\\"b\\\\c\"");
        let (mut plan, paths) = run();
        plan.mounts.push(crate::sandbox::Mount {
            kind: MountKind::ReadWrite,
            path: "/x\")) (allow default) ((".into(),
            source: None,
        });
        assert!(!profile(&plan, &paths).contains("\n(allow default)"));
    }
}

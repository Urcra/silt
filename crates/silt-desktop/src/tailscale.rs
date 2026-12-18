//! Discovering machines on the person's Tailscale network for Settings › Machines.
//!
//! Reads `tailscale status --json` when Tailscale is installed and running; a
//! missing or stopped Tailscale daemon simply yields no peers.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crate::daemon;
use crate::machines;

/// Another machine on the person's tailnet that can be reached over SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscalePeer {
    /// Suggested machine name, sanitized to pass [`machines::is_machine_name`].
    pub name: String,
    /// MagicDNS FQDN without trailing dot, e.g. `workstation.tail1234.ts.net`.
    pub dns_name: Option<String>,
    /// First Tailscale IPv4 (`100.x.y.z`), or IPv6 if no IPv4 is assigned.
    pub ip: Option<String>,
    /// Best SSH destination (`dns_name` when MagicDNS is available, else `ip`).
    pub destination: String,
    /// Peer OS as Tailscale reports it, e.g. `linux`, `macos`, `windows`.
    pub os: Option<String>,
    pub online: bool,
    /// Whether the peer advertises Tailscale SSH host keys.
    pub tailscale_ssh: bool,
}

impl TailscalePeer {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "dnsName": self.dns_name,
            "ip": self.ip,
            "destination": self.destination,
            "os": self.os,
            "online": self.online,
            "tailscaleSsh": self.tailscale_ssh,
        })
    }
}

/// Whether `destination` points at a Tailscale host (`*.ts.net`, `100.64.0.0/10`,
/// or `fd7a:115c:a1e0::/48`).
pub fn is_tailscale_destination(destination: &str) -> bool {
    let host = destination.rsplit_once('@').map_or(destination, |(_, host)| host).trim_matches(['[', ']']);
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    if lower.ends_with(".ts.net") {
        return true;
    }
    let Ok(ip) = host.parse::<IpAddr>() else {
        return false;
    };
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64,
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

fn clean_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.');
    let first = trimmed.split('.').next().unwrap_or(trimmed);
    let cleaned: String =
        first.chars().map(|ch| if ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | ' ') { ch } else { '-' }).collect();
    let cleaned = cleaned.trim().to_owned();
    machines::is_machine_name(&cleaned).then_some(cleaned)
}

fn is_phone_os(os: Option<&str>) -> bool {
    os.is_some_and(|os| {
        let lower = os.to_ascii_lowercase();
        lower == "ios" || lower == "android"
    })
}

/// Parses `tailscale status --json` into SSH-capable peers, online first.
pub fn parse_peers(json: &[u8]) -> Vec<TailscalePeer> {
    let Ok(root) = serde_json::from_slice::<serde_json::Value>(json) else {
        return Vec::new();
    };
    if root.get("BackendState").and_then(serde_json::Value::as_str) != Some("Running") {
        return Vec::new();
    }
    let Some(peers_map) = root.get("Peer").and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let mut peers = Vec::new();
    for entry in peers_map.values() {
        let os =
            entry.get("OS").and_then(serde_json::Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        if is_phone_os(os.as_deref()) {
            continue;
        }
        let dns_name = entry
            .get("DNSName")
            .and_then(serde_json::Value::as_str)
            .map(|s| s.trim().trim_end_matches('.').to_ascii_lowercase())
            .filter(|s| !s.is_empty() && machines::is_destination(s));
        let mut ips: Vec<IpAddr> = entry
            .get("TailscaleIPs")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str()?.trim().parse::<IpAddr>().ok())
            .collect();
        ips.sort_by_key(|ip| (ip.is_ipv6(), *ip));
        let ip = ips.first().map(ToString::to_string).filter(|s| machines::is_destination(s));
        let Some(destination) = dns_name.clone().or_else(|| ip.clone()) else {
            continue;
        };
        let host_name = entry.get("HostName").and_then(serde_json::Value::as_str).and_then(clean_name);
        let name = host_name
            .or_else(|| dns_name.as_deref().and_then(clean_name))
            .or_else(|| clean_name(&destination))
            .unwrap_or_else(|| "tailscale-peer".to_owned());
        let online = entry.get("Online").and_then(serde_json::Value::as_bool).unwrap_or(false);
        let tailscale_ssh = entry.get("sshHostKeys").and_then(serde_json::Value::as_array).is_some_and(|keys| !keys.is_empty());
        peers.push(TailscalePeer { name, dns_name, ip, destination, os, online, tailscale_ssh });
    }
    peers.sort_by(|a, b| b.online.cmp(&a.online).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    peers
}

fn find_tailscale() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SILT_TAILSCALE_BIN").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let name = if cfg!(windows) { "tailscale.exe" } else { "tailscale" };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let app_cli = PathBuf::from("/Applications/Tailscale.app/Contents/MacOS/Tailscale");
        if app_cli.is_file() {
            return Some(app_cli);
        }
    }
    None
}

/// Runs `tailscale status --json` (or reads `SILT_TAILSCALE_STATUS` in tests)
/// and returns discovered SSH-capable peers.
pub fn discover_peers() -> Vec<TailscalePeer> {
    if let Ok(raw) = std::env::var("SILT_TAILSCALE_STATUS") {
        return if raw.trim_start().starts_with('{') { parse_peers(raw.as_bytes()) } else { Vec::new() };
    }
    let Some(program) = find_tailscale() else {
        return Vec::new();
    };
    let mut command = Command::new(program);
    daemon::hide_console(&mut command);
    let Ok(output) = command.args(["status", "--json"]).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_peers(&output.stdout)
}

pub fn peers_json(peers: &[TailscalePeer]) -> serde_json::Value {
    serde_json::Value::Array(peers.iter().map(TailscalePeer::json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_tailscale_destinations() {
        for dest in [
            "nuc.tail1234.ts.net",
            "ada@nuc.tail1234.ts.net",
            "100.101.102.103",
            "me@100.64.0.1",
            "fd7a:115c:a1e0::42",
            "me@fd7a:115c:a1e0::1",
        ] {
            assert!(is_tailscale_destination(dest), "{dest}");
        }
        for dest in ["vps.example.com", "me@192.168.1.40", "nuc.local", "100.128.0.1", "gpu-box"] {
            assert!(!is_tailscale_destination(dest), "{dest}");
        }
    }

    #[test]
    fn parses_peers_skips_phones_and_sorts_online_first() {
        let json = br#"{
            "BackendState": "Running",
            "Peer": {
                "k1": {
                    "HostName": "offline-box",
                    "DNSName": "offline-box.tail1234.ts.net.",
                    "TailscaleIPs": ["100.64.0.10"],
                    "OS": "linux",
                    "Online": false
                },
                "k2": {
                    "HostName": "ada-iphone",
                    "DNSName": "ada-iphone.tail1234.ts.net.",
                    "TailscaleIPs": ["100.64.0.11"],
                    "OS": "iOS",
                    "Online": true
                },
                "k3": {
                    "HostName": "gpu-box",
                    "DNSName": "gpu-box.tail1234.ts.net.",
                    "TailscaleIPs": ["fd7a:115c:a1e0::3", "100.64.0.12"],
                    "OS": "linux",
                    "Online": true,
                    "sshHostKeys": ["ssh-ed25519 AAAAC3..."]
                }
            }
        }"#;
        let peers = parse_peers(json);
        assert_eq!(peers.len(), 2, "phone OS skipped");
        assert_eq!(peers[0].name, "gpu-box");
        assert_eq!(peers[0].destination, "gpu-box.tail1234.ts.net");
        assert_eq!(peers[0].ip.as_deref(), Some("100.64.0.12"));
        assert!(peers[0].online && peers[0].tailscale_ssh);
        assert_eq!(peers[1].name, "offline-box");
        assert!(!peers[1].online);
    }

    #[test]
    fn stopped_tailscale_yields_no_peers() {
        let json = br#"{"BackendState": "Stopped", "Peer": {"k1": {"HostName": "box", "TailscaleIPs": ["100.64.0.1"]}}}"#;
        assert!(parse_peers(json).is_empty());
    }
}

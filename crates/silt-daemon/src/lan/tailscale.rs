//! Tailscale discovery, HTTPS certificates (`tailscale cert`), and peer
//! identity (`tailscale whois`) for phones reaching this machine.
//!
//! Every probe is optional and non-fatal: a machine without Tailscale, or
//! without HTTPS certificates enabled on its tailnet, falls back cleanly.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::CertifiedKey;
use serde::Deserialize;

const STATUS_TIMEOUT: Duration = Duration::from_secs(3);
const CERT_TIMEOUT: Duration = Duration::from_secs(20);
const WHOIS_TIMEOUT: Duration = Duration::from_secs(3);
const WHOIS_TTL: Duration = Duration::from_secs(30);
const WHOIS_MAX_ENTRIES: usize = 128;

/// Whether `address` is inside Tailscale's address space: CGNAT IPv4
/// (`100.64.0.0/10`) or Tailscale ULA IPv6 (`fd7a:115c:a1e0::/48`).
pub(crate) fn is_tailscale_ip(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64,
        IpAddr::V6(v6) => {
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

/// What `tailscale status --json` says about this machine while Tailscale is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TailscaleInfo {
    /// MagicDNS FQDN without trailing dot, e.g. `workstation.tail1234.ts.net`.
    pub(crate) dns_name: Option<String>,
    /// This machine's Tailscale IPs, IPv4 first.
    pub(crate) ips: Vec<IpAddr>,
    /// The domain `tailscale cert` may issue a Let's Encrypt certificate for,
    /// when HTTPS certificates are enabled on the tailnet.
    pub(crate) cert_domain: Option<String>,
    /// This machine's own Tailscale user ID, for strict same-user auto-allow.
    pub(crate) self_user_id: Option<i64>,
    /// This machine's own Tailscale user login, e.g. `ada@example.com`.
    pub(crate) self_login: Option<String>,
}

/// WireGuard-verified identity of a Tailscale peer from `tailscale whois`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TailscalePeer {
    /// Stable node identifier (`Node.StableID`, or `Node.ID` as fallback).
    pub(crate) node_id: String,
    /// Short machine name (`Node.ComputedName` or first label of `Node.Name`).
    pub(crate) node_name: String,
    /// Owning Tailscale user ID.
    pub(crate) user_id: Option<i64>,
    /// Owning Tailscale user login, e.g. `ada@example.com`.
    pub(crate) login: Option<String>,
    /// Whether the peer is a tagged (service/shared) node rather than a personal device.
    pub(crate) is_tagged: bool,
}

/// Result of attempting to load or provision a Tailscale HTTPS certificate.
#[derive(Debug)]
pub(crate) enum CertOutcome {
    Ready {
        domain: String,
        key: Arc<CertifiedKey>,
    },
    /// HTTPS certificates are not enabled on the tailnet (`CertDomains` is empty).
    NotEnabled,
    /// `tailscale cert` refused permission on Linux; needs `--operator`.
    NeedsOperator {
        hint: String,
    },
    Failed(String),
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self", default)]
    self_node: Option<RawSelf>,
    #[serde(rename = "CertDomains", default)]
    cert_domains: Option<Vec<String>>,
    #[serde(rename = "User", default)]
    user: Option<HashMap<String, RawUser>>,
}

#[derive(Deserialize)]
struct RawSelf {
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Option<Vec<String>>,
    #[serde(rename = "UserID", default)]
    user_id: Option<i64>,
}

#[derive(Deserialize)]
struct RawUser {
    #[serde(rename = "LoginName", default)]
    login_name: Option<String>,
}

#[derive(Deserialize)]
struct RawWhois {
    #[serde(rename = "Node", default)]
    node: Option<RawWhoisNode>,
    #[serde(rename = "UserProfile", default)]
    user_profile: Option<RawWhoisUser>,
}

#[derive(Deserialize)]
struct RawWhoisNode {
    #[serde(rename = "StableID", default)]
    stable_id: Option<String>,
    #[serde(rename = "ID", default)]
    id: Option<i64>,
    #[serde(rename = "ComputedName", default)]
    computed_name: Option<String>,
    #[serde(rename = "Name", default)]
    name: Option<String>,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct RawWhoisUser {
    #[serde(rename = "ID", default)]
    id: Option<i64>,
    #[serde(rename = "LoginName", default)]
    login_name: Option<String>,
}

fn normalize_domain(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if trimmed.is_empty() { None } else { Some(trimmed) }
}

/// Parses `tailscale status --json`. Returns `None` unless `BackendState == "Running"`.
pub(crate) fn parse_status(json: &[u8]) -> Option<TailscaleInfo> {
    let raw: RawStatus = serde_json::from_slice(json).ok()?;
    if raw.backend_state != "Running" {
        return None;
    }
    let self_node = raw.self_node?;
    let dns_name = self_node.dns_name.as_deref().and_then(normalize_domain);
    let mut ips: Vec<IpAddr> = self_node
        .tailscale_ips
        .unwrap_or_default()
        .into_iter()
        .filter_map(|ip| ip.trim().parse::<IpAddr>().ok())
        .filter(|ip| is_tailscale_ip(*ip))
        .collect();
    ips.sort_by_key(|ip| (ip.is_ipv6(), *ip));
    ips.dedup();
    if ips.is_empty() && dns_name.is_none() {
        return None;
    }
    let cert_domains: Vec<String> =
        raw.cert_domains.unwrap_or_default().iter().filter_map(|domain| normalize_domain(domain)).collect();
    let cert_domain = dns_name
        .as_ref()
        .filter(|name| cert_domains.iter().any(|domain| domain == *name))
        .cloned()
        .or_else(|| cert_domains.into_iter().next());
    let self_user_id = self_node.user_id.filter(|id| *id != 0);
    let self_login = self_user_id
        .and_then(|id| raw.user.as_ref()?.get(&id.to_string()))
        .and_then(|user| user.login_name.as_deref())
        .map(str::trim)
        .filter(|login| !login.is_empty())
        .map(ToOwned::to_owned);
    Some(TailscaleInfo { dns_name, ips, cert_domain, self_user_id, self_login })
}

/// Parses `tailscale whois --json`.
pub(crate) fn parse_whois(json: &[u8]) -> Option<TailscalePeer> {
    let raw: RawWhois = serde_json::from_slice(json).ok()?;
    let node = raw.node?;
    let node_id = node
        .stable_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| node.id.filter(|id| *id != 0).map(|id| id.to_string()))?;
    let node_name = node
        .computed_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            node.name
                .as_deref()
                .and_then(|name| name.trim().trim_end_matches('.').split('.').next())
                .filter(|name| !name.is_empty())
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "Tailscale device".to_owned());
    let is_tagged = node.tags.is_some_and(|tags| !tags.is_empty());
    let user_id = raw.user_profile.as_ref().and_then(|u| u.id).filter(|id| *id != 0);
    let login = raw
        .user_profile
        .as_ref()
        .and_then(|u| u.login_name.as_deref())
        .map(str::trim)
        .filter(|login| !login.is_empty())
        .map(ToOwned::to_owned);
    Some(TailscalePeer { node_id, node_name, user_id, login, is_tagged })
}

/// Whether Tailscale probing is disabled for hermetic tests.
fn disabled_for_tests() -> bool {
    if let Ok(value) = std::env::var("SILT_LAN_TAILSCALE") {
        return value.eq_ignore_ascii_case("off") || value == "0" || value.eq_ignore_ascii_case("false");
    }
    // Fixtures that pin `SILT_LAN_ADDRESSES` stay deterministic even on
    // developer machines that happen to have Tailscale running.
    std::env::var_os("SILT_LAN_ADDRESSES").is_some() && std::env::var_os("SILT_LAN_TAILSCALE_BIN").is_none()
}

/// Locates the `tailscale` CLI binary.
pub(crate) fn binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SILT_LAN_TAILSCALE_BIN").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    if let Some(found) = silt_os::find_program("tailscale", &path) {
        return Some(found);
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

async fn run_cli(args: &[&str], timeout: Duration) -> io::Result<std::process::Output> {
    let program = binary().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "tailscale is not installed"))?;
    let mut command = tokio::process::Command::new(program);
    command.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tailscale command timed out"))?
}

/// Queries local `tailscale status --json` (or `SILT_LAN_TAILSCALE` JSON fixture).
pub(crate) async fn probe_status() -> Option<TailscaleInfo> {
    if disabled_for_tests() {
        return None;
    }
    if let Ok(raw) = std::env::var("SILT_LAN_TAILSCALE")
        && raw.trim_start().starts_with('{')
    {
        return parse_status(raw.as_bytes());
    }
    let output = run_cli(&["status", "--json"], STATUS_TIMEOUT).await.ok()?;
    if !output.status.success() {
        return None;
    }
    parse_status(&output.stdout)
}

/// Loads a PEM certificate chain and private key into a rustls [`CertifiedKey`].
pub(crate) fn load_certified_key(cert_path: &Path, key_path: &Path) -> io::Result<Arc<CertifiedKey>> {
    let invalid = |error: &dyn std::fmt::Display| io::Error::new(io::ErrorKind::InvalidData, error.to_string());
    let cert_pem = std::fs::read(cert_path)?;
    let key_pem = std::fs::read(key_path)?;
    let certs: Vec<CertificateDer<'static>> =
        CertificateDer::pem_slice_iter(&cert_pem).collect::<Result<Vec<_>, _>>().map_err(|e| invalid(&e))?;
    if certs.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "tailscale certificate file contained no certificates"));
    }
    let key = PrivateKeyDer::from_pem_slice(&key_pem).map_err(|e| invalid(&e))?;
    let signing = rustls::crypto::aws_lc_rs::default_provider().key_provider.load_private_key(key).map_err(|e| invalid(&e))?;
    Ok(Arc::new(CertifiedKey::new(certs, signing)))
}

fn operator_hint(person: Option<&str>) -> String {
    match person {
        Some(user) => format!("sudo tailscale set --operator={user}"),
        None => "sudo tailscale set --operator=$USER".to_owned(),
    }
}

/// Ensures a valid Tailscale Let's Encrypt certificate for `domain` is loaded,
/// calling `tailscale cert --min-validity 720h` when needed.
pub(crate) async fn ensure_cert(lan_dir: &Path, domain: &str, person: Option<&str>) -> CertOutcome {
    let ts_dir = lan_dir.join("tailscale");
    if let Err(error) = silt_os::create_private_dir(&ts_dir) {
        return CertOutcome::Failed(error.to_string());
    }
    let cert_path = ts_dir.join(format!("{domain}.crt"));
    let key_path = ts_dir.join(format!("{domain}.key"));

    // Fixture mode: if `SILT_LAN_TAILSCALE` supplies JSON and cert files are
    // already staged on disk, load them directly without invoking `tailscale`.
    if let Ok(raw) = std::env::var("SILT_LAN_TAILSCALE")
        && raw.trim_start().starts_with('{')
        && std::env::var_os("SILT_LAN_TAILSCALE_BIN").is_none()
    {
        return match load_certified_key(&cert_path, &key_path) {
            Ok(key) => CertOutcome::Ready { domain: domain.to_owned(), key },
            Err(_) => CertOutcome::NeedsOperator { hint: operator_hint(person) },
        };
    }

    let cert_arg = cert_path.to_string_lossy().into_owned();
    let key_arg = key_path.to_string_lossy().into_owned();
    let output =
        run_cli(&["cert", "--min-validity", "720h", "--cert-file", &cert_arg, "--key-file", &key_arg, domain], CERT_TIMEOUT)
            .await;

    match output {
        Ok(out) if out.status.success() => {
            // Tighten key permissions in case `tailscale cert` wrote with umask.
            if let Ok(key_bytes) = std::fs::read(&key_path) {
                let _ = silt_os::write_private(&key_path, &key_bytes);
            }
            match load_certified_key(&cert_path, &key_path) {
                Ok(key) => CertOutcome::Ready { domain: domain.to_owned(), key },
                Err(error) => CertOutcome::Failed(error.to_string()),
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let lower = stderr.to_ascii_lowercase();
            // If we already have a usable cached cert on disk, keep serving it
            // rather than dropping HTTPS on a transient error.
            if let Ok(key) = load_certified_key(&cert_path, &key_path) {
                return CertOutcome::Ready { domain: domain.to_owned(), key };
            }
            if lower.contains("access denied")
                || lower.contains("operator")
                || lower.contains("permission")
                || lower.contains("must be run as root")
            {
                CertOutcome::NeedsOperator { hint: operator_hint(person) }
            } else if lower.contains("not enabled") || lower.contains("https") && lower.contains("enable") {
                CertOutcome::NotEnabled
            } else if stderr.is_empty() {
                CertOutcome::Failed("tailscale cert failed".to_owned())
            } else {
                CertOutcome::Failed(stderr)
            }
        }
        Err(error) => {
            if let Ok(key) = load_certified_key(&cert_path, &key_path) {
                return CertOutcome::Ready { domain: domain.to_owned(), key };
            }
            CertOutcome::Failed(error.to_string())
        }
    }
}

/// Short-TTL cache for `tailscale whois --json` lookups keyed by peer IP.
#[derive(Debug, Default)]
pub(crate) struct WhoisCache {
    entries: Mutex<HashMap<IpAddr, (Option<TailscalePeer>, Instant)>>,
}

impl WhoisCache {
    /// Looks up the Tailscale identity of a connection `(remote, local)`.
    ///
    /// In production, requires `remote.ip()` to be a Tailscale IP and
    /// `local.ip()` to be one of this machine's own Tailscale IPs (preventing
    /// a LAN host from spoofing a `100.64.0.0/10` source IP on eth0).
    pub(crate) async fn lookup(&self, remote: SocketAddr, local: SocketAddr, self_ips: &[IpAddr]) -> Option<TailscalePeer> {
        let remote_ip = remote.ip().to_canonical();
        let local_ip = local.ip().to_canonical();

        // Fixture override for deterministic integration tests over loopback.
        if let Ok(raw) = std::env::var("SILT_LAN_TAILSCALE_WHOIS")
            && !raw.trim().is_empty()
        {
            if raw.eq_ignore_ascii_case("none") {
                return None;
            }
            return parse_whois(raw.as_bytes());
        }

        if !is_tailscale_ip(remote_ip) {
            return None;
        }
        if !self_ips.iter().any(|ip| ip.to_canonical() == local_ip) {
            return None;
        }

        {
            let cache = self.entries.lock().expect("lock");
            if let Some((peer, at)) = cache.get(&remote_ip)
                && at.elapsed() < WHOIS_TTL
            {
                return peer.clone();
            }
        }

        let target = format!("{remote}");
        let resolved = match run_cli(&["whois", "--json", &target], WHOIS_TIMEOUT).await {
            Ok(out) if out.status.success() => parse_whois(&out.stdout),
            _ => None,
        };

        let mut cache = self.entries.lock().expect("lock");
        if cache.len() >= WHOIS_MAX_ENTRIES {
            cache.retain(|_, (_, at)| at.elapsed() < WHOIS_TTL);
            if cache.len() >= WHOIS_MAX_ENTRIES {
                cache.clear();
            }
        }
        cache.insert(remote_ip, (resolved.clone(), Instant::now()));
        resolved
    }

    pub(crate) fn clear(&self) {
        self.entries.lock().expect("lock").clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_tailscale_ipv4_and_ipv6_ranges() {
        for ip in ["100.64.0.1", "100.100.100.100", "100.127.255.254", "fd7a:115c:a1e0::1", "::ffff:100.101.102.103"] {
            assert!(is_tailscale_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["192.168.1.1", "10.0.0.1", "100.63.255.255", "100.128.0.1", "127.0.0.1", "fd12::1", "8.8.8.8"] {
            assert!(!is_tailscale_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn parses_running_tailscale_status_with_cert_domain() {
        let json = br#"{
            "BackendState": "Running",
            "Self": {
                "DNSName": "Workstation.tail1234.ts.net.",
                "TailscaleIPs": ["fd7a:115c:a1e0::42", "100.101.102.103"],
                "UserID": 42
            },
            "CertDomains": ["workstation.tail1234.ts.net"],
            "User": {
                "42": { "LoginName": "ada@example.com" }
            }
        }"#;
        let info = parse_status(json).expect("running");
        assert_eq!(info.dns_name.as_deref(), Some("workstation.tail1234.ts.net"));
        assert_eq!(info.cert_domain.as_deref(), Some("workstation.tail1234.ts.net"));
        assert_eq!(info.ips, vec!["100.101.102.103".parse::<IpAddr>().unwrap(), "fd7a:115c:a1e0::42".parse::<IpAddr>().unwrap()]);
        assert_eq!(info.self_user_id, Some(42));
        assert_eq!(info.self_login.as_deref(), Some("ada@example.com"));
    }

    #[test]
    fn ignores_stopped_tailscale_status() {
        let json = br#"{"BackendState": "Stopped", "Self": {"TailscaleIPs": ["100.64.0.1"]}}"#;
        assert!(parse_status(json).is_none());
    }

    #[test]
    fn parses_tailscale_whois_for_personal_and_tagged_devices() {
        let personal = br#"{
            "Node": {
                "StableID": "n12345CNTRL",
                "ID": 999,
                "ComputedName": "ada-iphone",
                "Name": "ada-iphone.tail1234.ts.net."
            },
            "UserProfile": {
                "ID": 42,
                "LoginName": "ada@example.com"
            }
        }"#;
        let peer = parse_whois(personal).expect("personal peer");
        assert_eq!(peer.node_id, "n12345CNTRL");
        assert_eq!(peer.node_name, "ada-iphone");
        assert_eq!(peer.user_id, Some(42));
        assert_eq!(peer.login.as_deref(), Some("ada@example.com"));
        assert!(!peer.is_tagged);

        let tagged = br#"{
            "Node": {
                "ID": 777,
                "Name": "ci-runner.tail1234.ts.net.",
                "Tags": ["tag:ci"]
            },
            "UserProfile": { "ID": 42, "LoginName": "tagged-devices" }
        }"#;
        let peer = parse_whois(tagged).expect("tagged peer");
        assert_eq!(peer.node_id, "777");
        assert_eq!(peer.node_name, "ci-runner");
        assert!(peer.is_tagged);
    }

    #[test]
    fn loads_pem_certificate_and_key_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let params = rcgen::CertificateParams::new(vec!["workstation.tail1234.ts.net".to_owned()]).unwrap();
        let cert = params.self_signed(&key).unwrap();
        let cert_path = dir.path().join("cert.pem");
        let key_path = dir.path().join("key.pem");
        std::fs::write(&cert_path, cert.pem()).unwrap();
        std::fs::write(&key_path, key.serialize_pem()).unwrap();
        let loaded = load_certified_key(&cert_path, &key_path).expect("loads cert");
        assert_eq!(loaded.cert.len(), 1);
    }
}

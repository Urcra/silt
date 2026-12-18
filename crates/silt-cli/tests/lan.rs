//! Phones on the local network with no server (ADR 0112): a phone, played
//! by curl trusting only the machine's own authority, gets the certificate,
//! pairs once the person allows it here, and may do only what it was given.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Machine, eventually, origin, temp_root};
use serde_json::{Value, json};

const IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/19.0 Mobile/15E148 Safari/604.1";

/// Two free ports in a row: the listener's and the certificate's page's.
/// They're below every system's ephemeral range, where other tests'
/// listeners get theirs: Windows hands those out in turn, so the port after
/// one is often the next taken. macOS and Windows let a listener on 0.0.0.0
/// share a port with another's on 127.0.0.1, which then answers what curl
/// sends there, so both must be free.
fn free_ports() -> u16 {
    let free = |port: u16| {
        std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() && std::net::TcpListener::bind(("0.0.0.0", port)).is_ok()
    };
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("after 1970").subsec_nanos();
    let start = (seed ^ std::process::id()) % 10_000;
    (0..10_000)
        .map(|step| 20_000 + u16::try_from((start + step * 2) % 10_000).expect("small"))
        .find(|&port| free(port) && free(port + 1))
        .expect("two free ports")
}

/// A phone: its own cookies, trusting only the machine's authority, and
/// reaching the machine's `.local` name on loopback.
struct Phone {
    jar: PathBuf,
    authority: PathBuf,
    host: String,
    port: u16,
}

impl Phone {
    fn new(root: &Path, name: &str, machine: &Machine, host: &str, port: u16) -> Self {
        Self {
            jar: root.join(format!("{name}.cookies")),
            authority: machine.silt_home.join("lan/ca.pem"),
            host: host.to_owned(),
            port,
        }
    }

    /// The status and body of `method` `path`; `app` sends what the app
    /// sends with a change, its header and origin.
    fn ask(&self, method: &str, path: &str, body: Option<Value>, app: bool) -> (u16, String) {
        let mut command = Command::new("curl");
        command
            .args(["-s", "--noproxy", "*", "-w", "\n%{http_code}", "-X", method, "-A", IPHONE, "--cacert"])
            .arg(&self.authority)
            .arg("--resolve")
            .arg(format!("{}:{}:127.0.0.1", self.host, self.port))
            .arg("-c")
            .arg(&self.jar)
            .arg("-b")
            .arg(&self.jar);
        // Schannel, Windows' curl, can't check revocation for a private authority.
        if cfg!(windows) {
            command.arg("--ssl-no-revoke");
        }
        if app {
            command.args(["-H", "X-Silt-Request: 1", "-H"]).arg(format!("Origin: https://{}:{}", self.host, self.port));
        }
        if let Some(body) = body {
            command.args(["-H", "Content-Type: application/json", "--data"]).arg(body.to_string());
        }
        let output = command.arg(format!("https://{}:{}{path}", self.host, self.port)).output().expect("curl runs");
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let (body, status) = text.rsplit_once('\n').unwrap_or(("", "0"));
        let code = status.parse().unwrap_or(0);
        if code == 0 {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return (0, stderr.into_owned());
        }
        (code, body.to_owned())
    }

    fn get(&self, path: &str) -> (u16, String) {
        self.ask("GET", path, None, false)
    }
}

fn plain(port: u16, path: &str) -> (u16, Vec<u8>) {
    let output = Command::new("curl")
        .args(["-s", "--noproxy", "*", "-w", "\n%{http_code}"])
        .arg(format!("http://127.0.0.1:{}{path}", port + 1))
        .output()
        .expect("curl runs");
    let split = output.stdout.iter().rposition(|byte| *byte == b'\n').unwrap_or(0);
    let status = String::from_utf8_lossy(&output.stdout[split + 1..]).parse().unwrap_or(0);
    (status, output.stdout[..split].to_vec())
}

fn pem_body(pem: &str) -> Vec<u8> {
    use base64::Engine as _;
    let body: String = pem.lines().filter(|line| !line.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD.decode(body).expect("base64")
}

#[test]
fn a_phone_on_the_network_pairs_with_no_server_and_may_do_only_what_it_was_given() {
    let root = temp_root("silt-lan");
    let origin = origin(root.path());
    let machine = Machine::without_server(root.path(), "workstation", &origin);
    let port = free_ports();
    let port_text = port.to_string();
    let envs = [("SILT_LAN_PORT", port_text.as_str())];

    let said = String::from_utf8_lossy(&machine.silt_with(&["lan", "on"], &envs).stdout).into_owned();
    assert!(said.contains("phones on this network: on") || said.contains("isn't on a local network"), "{said}");
    let view = machine.web("GET", "/api/lan", None);
    let host = view["host"].as_str().expect("a .local name").to_owned();
    assert!(host.starts_with("silt-") && host.ends_with(".local"), "{host}");
    assert_eq!(view["port"], port);

    // The certificate's page, over plain HTTP: the authority, and nothing else.
    let (status, der) = plain(port, "/silt-ca.crt");
    assert_eq!(status, 200);
    let authority = std::fs::read_to_string(machine.silt_home.join("lan/ca.pem")).expect("the authority");
    assert_eq!(der, pem_body(&authority));
    let (status, page) = plain(port, "/trust");
    assert_eq!(status, 200);
    assert!(String::from_utf8_lossy(&page).contains(&view["fingerprint"].as_str().expect("fingerprint")[..11]));
    assert_eq!(plain(port, "/api/threads").0, 404, "the plain port serves no API");

    let phone = Phone::new(root.path(), "phone", &machine, &host, port);
    assert_eq!(phone.get("/api/threads").0, 401, "unpaired");
    let (status, _) = {
        let output = Command::new("curl")
            .args(["-s", "--noproxy", "*", "-k", "-o", "/dev/null", "-w", "%{http_code}"])
            .arg(format!("https://127.0.0.1:{port}/api/threads"))
            .output()
            .expect("curl runs");
        (String::from_utf8_lossy(&output.stdout).into_owned(), ())
    };
    assert_eq!(status, "403", "a host that isn't this machine's own name or address, as DNS rebinding would send");

    // A code, opened by the phone: it waits for the person, and the code is used up.
    let pairing = machine.web("POST", "/api/lan/pair", Some(json!({})))["pairing"].clone();
    let code = pairing["code"].as_str().expect("a code").replace('-', "");
    assert!(pairing["url"].as_str().unwrap().ends_with(&format!("/pair/{code}")));
    let (status, waiting) = phone.get(&format!("/pair/{code}"));
    assert_eq!(status, 200, "{waiting}");
    assert!(waiting.contains("Waiting for you to allow this phone"), "{waiting}");
    let other = Phone::new(root.path(), "other", &machine, &host, port);
    assert_eq!(other.get(&format!("/pair/{code}")).0, 404, "a code pairs once");
    assert_eq!(phone.get("/api/threads").0, 401, "not until the person allows it");

    let asks = machine.web("GET", "/api/lan", None)["asks"].clone();
    assert_eq!(asks[0]["phone"], "iPhone · Safari 19");
    assert_eq!(asks[0]["from"], "127.0.0.1");
    machine.web("POST", &format!("/api/lan/asks/{}", asks[0]["id"].as_str().unwrap()), Some(json!({"allow": true})));
    let (status, paired) = phone.get(&format!("/pair/{code}"));
    assert_eq!(status, 200);
    assert!(paired.contains("answer permissions and review merge requests"), "{paired}");
    assert!(
        paired.contains(&format!(":{}/trust\"", port + 1)),
        "the certificate, for a phone that went past the warning: {paired}"
    );

    // Paired: it reads, and is refused what it wasn't given.
    let (status, threads) = phone.get("/api/threads");
    assert_eq!(status, 200, "{threads}");
    let (status, me) = phone.get("/api/lan/me");
    assert_eq!(status, 200, "{me}");
    let me: Value = serde_json::from_str(&me).unwrap();
    assert_eq!(me["capabilities"]["send_prompts"], false);
    assert!(me["push_key"].as_str().is_some_and(|key| key.len() > 80));
    assert_eq!(phone.get("/api/lan").0, 403, "a phone doesn't change this machine");
    let cancel = "/api/threads/535c3cecd5e3/agent/cancel";
    let (status, said) = phone.ask("POST", cancel, None, false);
    assert_eq!(status, 403, "a change without the app's header and origin: {said}");
    let (status, said) = phone.ask("POST", cancel, None, true);
    assert_eq!(status, 403, "{said}");
    assert!(said.contains("may not send prompts"), "{said}");
    let (status, said) = phone.ask("POST", "/api/lan/forget", None, true);
    assert_eq!(status, 403, "{said}");

    // Given more, it may; signed out, it may nothing.
    let id = machine.web("GET", "/api/lan", None)["phones"][0]["id"].as_str().expect("the phone").to_owned();
    let mut capabilities = me["capabilities"].clone();
    capabilities["send_prompts"] = json!(true);
    machine.web("PATCH", &format!("/api/lan/phones/{id}"), Some(json!({"capabilities": capabilities})));
    let (status, said) = phone.ask("POST", cancel, None, true);
    assert_ne!(status, 403, "{said}");
    machine.web("POST", &format!("/api/lan/phones/{id}/revoke"), None);
    assert_eq!(phone.get("/api/threads").0, 401);

    // It stays on across a restart, and off once turned off.
    machine.silt(&["daemon", "stop"]);
    let status = String::from_utf8_lossy(&machine.silt_with(&["lan", "status"], &envs).stdout).into_owned();
    assert!(!status.contains(": off"), "{status}");
    assert!(eventually(|| phone.get("/api/threads").0 == 401), "listening again after the restart");
    machine.silt_with(&["lan", "off"], &envs);
    assert!(eventually(|| phone.get("/api/threads").0 == 0), "nothing listens once it's off");
}

#[test]
fn tailscale_sni_device_auth_switch_and_auto_allow_work_end_to_end() {
    let root = temp_root("silt-lan-tailscale");
    let origin = origin(root.path());
    let machine = Machine::without_server(root.path(), "workstation", &origin);
    let port = free_ports();
    let port_text = port.to_string();

    // Stage a separate test CA + leaf cert for the Tailscale MagicDNS domain so we
    // can prove TLS SNI serves the Tailscale cert for `*.ts.net` and Silt's CA for `.local`.
    let ts_domain = "workstation.tail1234.ts.net";
    let ts_dir = machine.silt_home.join("lan/tailscale");
    std::fs::create_dir_all(&ts_dir).unwrap();
    let ts_ca_key = rcgen::KeyPair::generate().unwrap();
    let mut ts_ca_params = rcgen::CertificateParams::default();
    ts_ca_params.distinguished_name = rcgen::DistinguishedName::new();
    ts_ca_params.distinguished_name.push(rcgen::DnType::CommonName, "Test Tailscale Root CA");
    ts_ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ts_ca_params.key_usages =
        vec![rcgen::KeyUsagePurpose::KeyCertSign, rcgen::KeyUsagePurpose::CrlSign, rcgen::KeyUsagePurpose::DigitalSignature];
    let ts_ca_pem = ts_ca_params.self_signed(&ts_ca_key).unwrap().pem();
    let ts_ca_path = root.path().join("ts-ca.pem");
    std::fs::write(&ts_ca_path, &ts_ca_pem).unwrap();
    let ts_issuer = rcgen::Issuer::from_ca_cert_pem(&ts_ca_pem, ts_ca_key).unwrap();
    let ts_leaf_key = rcgen::KeyPair::generate().unwrap();
    let mut ts_leaf_params = rcgen::CertificateParams::new(vec![ts_domain.to_owned()]).unwrap();
    ts_leaf_params.distinguished_name = rcgen::DistinguishedName::new();
    ts_leaf_params.distinguished_name.push(rcgen::DnType::CommonName, ts_domain);
    ts_leaf_params.key_usages = vec![rcgen::KeyUsagePurpose::DigitalSignature];
    ts_leaf_params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    let ts_leaf = ts_leaf_params.signed_by(&ts_leaf_key, &ts_issuer).unwrap();
    std::fs::write(ts_dir.join(format!("{ts_domain}.crt")), format!("{}{ts_ca_pem}", ts_leaf.pem())).unwrap();
    std::fs::write(ts_dir.join(format!("{ts_domain}.key")), ts_leaf_key.serialize_pem()).unwrap();

    let ts_status = json!({
        "BackendState": "Running",
        "Self": {
            "DNSName": format!("{ts_domain}."),
            "TailscaleIPs": ["100.101.102.103"],
            "UserID": 42
        },
        "CertDomains": [ts_domain],
        "User": { "42": { "LoginName": "ada@example.com" } }
    })
    .to_string();
    let ts_whois = json!({
        "Node": {
            "StableID": "n-iphone-1",
            "ComputedName": "ada-iphone",
            "Name": "ada-iphone.tail1234.ts.net."
        },
        "UserProfile": { "ID": 42, "LoginName": "ada@example.com" }
    })
    .to_string();
    let envs = [
        ("SILT_LAN_PORT", port_text.as_str()),
        ("SILT_LAN_ADDRESSES", "192.168.1.23"),
        ("SILT_LAN_TAILSCALE", ts_status.as_str()),
        ("SILT_LAN_TAILSCALE_WHOIS", ts_whois.as_str()),
    ];

    let said = String::from_utf8_lossy(&machine.silt_with(&["lan", "on"], &envs).stdout).into_owned();
    assert!(said.contains(ts_domain) && said.contains("trusted HTTPS"), "{said}");
    let view = machine.web("GET", "/api/lan", None);
    let lan_host = view["host"].as_str().expect("lan host").to_owned();
    assert_eq!(view["tailscale"]["https_ready"], true);
    assert_eq!(view["tailscale"]["url"], format!("https://{ts_domain}:{port}"));

    // Phone trusting ONLY the Tailscale CA (not Silt's CA) connects via SNI to `*.ts.net`.
    let ts_phone =
        Phone { jar: root.path().join("ts-safari.cookies"), authority: ts_ca_path.clone(), host: ts_domain.to_owned(), port };
    let (status, body) = ts_phone.get("/api/threads");
    assert_eq!(status, 401, "unpaired before approval: {body}");

    // Pair once via Safari over Tailscale.
    let pairing = machine.web("POST", "/api/lan/pair", Some(json!({})))["pairing"].clone();
    let code = pairing["code"].as_str().expect("code").replace('-', "");
    assert_eq!(pairing["tailscale_url"], format!("https://{ts_domain}:{port}/pair/{code}"));
    assert_eq!(ts_phone.get(&format!("/pair/{code}")).0, 200);
    let asks = machine.web("GET", "/api/lan", None)["asks"].clone();
    assert_eq!(asks[0]["tailscale_user"], "ada@example.com");
    machine.web("POST", &format!("/api/lan/asks/{}", asks[0]["id"].as_str().unwrap()), Some(json!({"allow": true})));
    let (status, paired_page) = ts_phone.get(&format!("/pair/{code}"));
    assert_eq!(status, 200);
    assert!(!paired_page.contains("Went past a certificate warning"), "trusted Tailscale HTTPS needs no CA note");

    // A second browser / Home Screen PWA on the SAME Tailscale phone (empty cookie jar!)
    // authenticates automatically via its WireGuard Tailscale Node ID, with no re-pairing.
    let ts_pwa =
        Phone { jar: root.path().join("ts-pwa-empty.cookies"), authority: ts_ca_path.clone(), host: ts_domain.to_owned(), port };
    assert_eq!(ts_pwa.get("/api/threads").0, 200, "PWA on same Tailscale node signs in automatically");
    let (status, me_body) = ts_pwa.get("/api/lan/me");
    assert_eq!(status, 200);
    let me: Value = serde_json::from_str(&me_body).unwrap();
    assert_eq!(me["via"], "tailscale");
    assert_eq!(me["tailscale_https"], true);
    assert_eq!(me["lan_url"], format!("https://{lan_host}:{port}"));
    assert_eq!(me["tailscale_url"], format!("https://{ts_domain}:{port}"));
    assert_eq!(machine.web("GET", "/api/lan", None)["phones"].as_array().unwrap().len(), 1, "still one phone");
    // CSRF protection still holds on Tailscale-authenticated writes.
    assert_eq!(ts_pwa.ask("POST", "/api/lan/switch", Some(json!({"target": "lan"})), false).0, 403);

    // One-tap switch from Tailscale to LAN: mints a single-use ticket and signs the LAN
    // browser into the same phone record without re-approval.
    let (status, switched) = ts_pwa.ask("POST", "/api/lan/switch", Some(json!({"target": "lan"})), true);
    assert_eq!(status, 200, "{switched}");
    let switch_url = serde_json::from_str::<Value>(&switched).unwrap()["url"].as_str().unwrap().to_owned();
    let switch_path = switch_url.split(&format!("{lan_host}:{port}")).nth(1).expect("lan switch path");
    let lan_phone = Phone::new(root.path(), "lan-after-switch", &machine, &lan_host, port);
    assert_eq!(lan_phone.get(switch_path).0, 303, "switch sets cookie and redirects");
    assert_eq!(lan_phone.get("/api/threads").0, 200, "authenticated on LAN after switch");
    assert_eq!(lan_phone.get(switch_path).0, 410, "switch ticket is single-use");
    assert_eq!(machine.web("GET", "/api/lan", None)["phones"].as_array().unwrap().len(), 1, "same phone record");

    // Scope switching: LAN-only removes Tailscale cert & rejects Tailscale host;
    // Tailscale-only rejects LAN host while serving Tailscale immediately.
    machine.silt_with(&["lan", "set", "--scope", "lan"], &envs);
    let lan_only_ts = ts_pwa.get("/api/threads").0;
    assert!(matches!(lan_only_ts, 0 | 403), "Tailscale host rejected in LAN-only scope: {lan_only_ts}");
    assert_eq!(lan_phone.get("/api/threads").0, 200, "LAN host still works in LAN-only scope");
    machine.silt_with(&["lan", "set", "--scope", "tailscale"], &envs);
    assert_eq!(lan_phone.get("/api/threads").0, 403, "LAN host rejected in Tailscale-only scope");
    assert_eq!(ts_pwa.get("/api/threads").0, 200, "Tailscale host works in Tailscale-only scope");

    // Revoking the phone signs it out and blocks its Tailscale node even with auto-allow on.
    machine.silt_with(&["lan", "set", "--scope", "both"], &envs);
    let phone_id = machine.web("GET", "/api/lan", None)["phones"][0]["id"].as_str().unwrap().to_owned();
    machine.silt_with(&["lan", "set", "--tailscale-auto-allow", "on"], &envs);
    machine.silt_with(&["lan", "revoke", &phone_id], &envs);
    assert_eq!(ts_pwa.get("/api/threads").0, 401, "revoked node stays blocked even with auto-allow on");
    assert_eq!(lan_phone.get("/api/threads").0, 401, "revoked LAN cookie also stops working");

    // Forgetting clears the revocation list, so auto-allow admits this personal Tailscale device cleanly.
    machine.web("POST", "/api/lan/forget", None);
    assert_eq!(ts_pwa.get("/api/threads").0, 200, "auto-allow admits personal Tailscale device");
    let phones = machine.web("GET", "/api/lan", None)["phones"].clone();
    assert_eq!(phones.as_array().unwrap().len(), 1);
    assert_eq!(phones[0]["name"], "ada-iphone");
    assert_eq!(phones[0]["tailscale_user"], "ada@example.com");

    machine.silt_with(&["lan", "off"], &envs);
}

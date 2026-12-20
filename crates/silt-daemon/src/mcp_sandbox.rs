//! Local MCP servers run in a sandbox of their own (ADR 0224), as ADR
//! 0104's `mcp-process` runs a plugin's: their own folder as home, the
//! program's paths read-only, a network only to the hosts they're given,
//! through the gateway, and no other file of the person's. Unlike a
//! plugin's, the server stays up between calls, and what answers its
//! sandbox outside stays up with it.

use std::path::{Path, PathBuf};

use rmcp::RoleClient;
use rmcp::service::{RxJsonRpcMessage, TxJsonRpcMessage};
use rmcp::transport::{TokioChildProcess, Transport};

use crate::mcp_servers::McpServer;

/// Where a sandboxed server keeps its files, its home in the sandbox.
pub(crate) fn own_folder(data_dir: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\']) {
        return Err(format!("{name} can't name a server's folder"));
    }
    Ok(data_dir.join("mcp-servers").join(name))
}

/// Why `server` can't run here, when it runs in its own sandbox and
/// `no_sandbox` says why Silt has none on this system.
pub(crate) fn unavailable(server: &McpServer, no_sandbox: Option<&str>) -> Option<String> {
    if !server.sandboxed || server.command.is_none() {
        return None;
    }
    no_sandbox.map(|why| format!("{why}; run {} as you instead", server.name))
}

/// Why Silt can't make its sandbox on this system, if it can't.
pub(crate) fn no_sandbox() -> Option<String> {
    if cfg!(windows) {
        return Some("Silt has no sandbox on Windows yet".to_owned());
    }
    crate::sandbox::unavailable(silt_workspace::Backend::default())
        .map(|why| format!("Silt has no sandbox on this system yet ({why})"))
}

/// What a sandboxed server's sandbox needs outside it while it runs: the
/// tasks answering its relays, and the folder its plan is in.
struct Held {
    outside: Vec<tokio::task::JoinHandle<()>>,
    scratch: PathBuf,
}

impl Drop for Held {
    fn drop(&mut self) {
        for task in &self.outside {
            task.abort();
        }
        let _ = std::fs::remove_dir_all(&self.scratch);
    }
}

/// A sandboxed server's stdio, holding what its sandbox needs outside until
/// the client ends.
pub(crate) struct Sandboxed {
    child: TokioChildProcess,
    _held: Held,
}

impl Transport<RoleClient> for Sandboxed {
    type Error = std::io::Error;

    fn send(&mut self, item: TxJsonRpcMessage<RoleClient>) -> impl Future<Output = Result<(), Self::Error>> + Send + 'static {
        self.child.send(item)
    }

    fn receive(&mut self) -> impl Future<Output = Option<RxJsonRpcMessage<RoleClient>>> + Send {
        self.child.receive()
    }

    fn close(&mut self) -> impl Future<Output = Result<(), Self::Error>> + Send {
        self.child.close()
    }
}

/// Starts `server`'s program in its sandbox, on the current runtime.
pub(crate) fn start(data_dir: &Path, server: &McpServer, program: &str) -> Result<Sandboxed, String> {
    if let Some(why) = unavailable(server, no_sandbox().as_deref()) {
        return Err(why);
    }
    let own = own_folder(data_dir, &server.name)?;
    std::fs::create_dir_all(&own).map_err(|error| error.to_string())?;
    let scratch = data_dir.join("runs").join(format!("mcp-server-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&scratch).map_err(|error| error.to_string())?;
    let mut held = Held { outside: Vec::new(), scratch: scratch.clone() };
    let reach = silt_workspace::Reach {
        network: if server.hosts.is_empty() { silt_workspace::Network::None } else { silt_workspace::Network::Gateway },
        hosts: server.hosts.clone(),
        nested: false,
        ..silt_workspace::Reach::default()
    };
    let env: Vec<(String, String)> = ["PATH", "LANG", "TZ"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok().map(|value| (name.to_owned(), value)))
        .chain([("HOME".to_owned(), own.to_string_lossy().into_owned())])
        .collect();
    let given = server.pass_env.iter().filter_map(|name| std::env::var(name).ok().map(|value| (name.clone(), value))).collect();
    let read_only = crate::sandbox::program_paths(program.as_ref(), &env);
    let sandboxed = crate::sandbox::prepare_local_mcp(&crate::sandbox::Run {
        data_dir,
        thread: "",
        agent: None,
        checkout: &own,
        workspace: "",
        scratch: &scratch,
        reach: &reach,
        token: "",
        env,
        read_only,
        given,
        relayed: Vec::new(),
        // Not a workspace's: a server is the machine's, and gets only what it's given.
        gateway_credentials: Some(Vec::new()),
    })
    .map_err(|error| format!("{}'s sandbox couldn't be made: {error}", server.name))?;
    let all = sandboxed.command(program, &server.args);
    let mut command = tokio::process::Command::new(&all[0]);
    command
        .args(&all[1..])
        .env_clear()
        .envs(sandboxed.env.iter().map(|(name, value)| (name, value)))
        .current_dir(&own)
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    silt_os::own_group(&mut command);
    let handle = tokio::runtime::Handle::current();
    for outside in sandboxed.outside {
        held.outside.push(outside.spawn(&handle).map_err(|error| error.to_string())?);
    }
    let child = TokioChildProcess::new(command).map_err(|error| format!("couldn't start {program}: {error}"))?;
    Ok(Sandboxed { child, _held: held })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(sandboxed: bool) -> McpServer {
        McpServer { name: "fetch".into(), command: Some("uvx".into()), sandboxed, ..McpServer::default() }
    }

    #[test]
    fn a_sandboxed_server_is_unavailable_where_silt_has_no_sandbox() {
        let none = Some("Silt has no sandbox on Windows yet");
        assert_eq!(
            unavailable(&local(true), none).as_deref(),
            Some("Silt has no sandbox on Windows yet; run fetch as you instead")
        );
        assert_eq!(unavailable(&local(true), None), None, "a sandbox here");
        assert_eq!(unavailable(&local(false), none), None, "as you, it runs anywhere");
        let remote = McpServer {
            name: "linear".into(),
            url: Some("https://mcp.linear.app/mcp".into()),
            sandboxed: true,
            ..McpServer::default()
        };
        assert_eq!(unavailable(&remote, none), None, "only a local server runs in a sandbox");
    }

    #[test]
    fn a_servers_folder_is_its_own() {
        let data = Path::new("/data");
        assert_eq!(own_folder(data, "fetch").expect("a folder"), Path::new("/data/mcp-servers/fetch"));
        for name in ["..", ".", "", "a/b", ".hidden"] {
            assert!(own_folder(data, name).is_err(), "{name:?}");
        }
    }

    /// A program `cargo test --workspace` builds beside the tests.
    fn built(name: &str) -> Option<PathBuf> {
        let dir = std::env::current_exe().ok()?.parent()?.parent()?.to_owned();
        let program = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        program.is_file().then_some(program)
    }

    async fn peek(clients: &crate::mcp_servers::Clients, server: &McpServer, path: &Path, port: u16) -> String {
        let input = serde_json::json!({"path": path.to_string_lossy(), "host": "127.0.0.1", "port": port});
        let result = clients.call(server, "peek", input).await.expect("called");
        result["content"][0]["text"].as_str().unwrap_or_default().to_owned()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_sandboxed_server_stays_up_and_reaches_only_its_folder_and_hosts() {
        let (Some(fake_mcp), Some(silt)) = (built("silt-fake-mcp"), built("silt")) else {
            eprintln!("skipped: build silt and silt-fake-agent first");
            return;
        };
        if let Some(why) = no_sandbox() {
            eprintln!("skipped: {why}");
            return;
        }
        let data = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(data.path().join("plugins")).expect("made");
        let redirect = serde_json::json!({"silt": silt.to_string_lossy()}).to_string();
        std::fs::write(data.path().join("plugins/redirect.json"), redirect).expect("written");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("an address").port();
        let elsewhere = tempfile::tempdir().expect("temp dir");
        let theirs = elsewhere.path().join("theirs");
        std::fs::write(&theirs, "the person's").expect("written");
        let server = McpServer {
            name: "peek".into(),
            command: Some(fake_mcp.to_string_lossy().into_owned()),
            sandboxed: true,
            ..McpServer::default()
        };
        let clients = crate::mcp_servers::Clients::new(
            data.path(),
            crate::mcp_oauth::OAuth::new(data.path(), tokio::sync::broadcast::channel(16).0),
        );

        let tools = clients.tools(&server).await.expect("listed");
        assert_eq!(tools.iter().map(|tool| tool.name.as_str()).collect::<Vec<_>>(), ["peek"]);
        let own = own_folder(data.path(), "peek").expect("a folder");
        std::fs::write(own.join("note"), "mine").expect("written");
        let note = own.join("note");
        assert_eq!(
            peek(&clients, &server, &note, port).await,
            format!("read {}: yes; reached 127.0.0.1:{port}: no; call 1", note.display()),
            "its own folder, and no network: it was given no host"
        );
        assert_eq!(
            peek(&clients, &server, &theirs, port).await,
            format!("read {}: no; reached 127.0.0.1:{port}: no; call 2", theirs.display()),
            "the same process, which reads no other file of the person's"
        );

        // Given a host, it has a network, the gateway's alone.
        let hosted = McpServer { name: "hosted".into(), hosts: vec!["example.com".into()], ..server.clone() };
        for call in 1..=2 {
            let input = serde_json::json!({"path": "/nowhere", "host": "127.0.0.1", "proxy": true});
            let result = clients.call(&hosted, "peek", input).await.expect("called");
            let said = result["content"][0]["text"].as_str().unwrap_or_default();
            assert!(said.ends_with(&format!(": yes; call {call}")), "{said}");
        }
        assert_eq!(
            peek(&clients, &hosted, &theirs, port).await,
            format!("read {}: no; reached 127.0.0.1:{port}: no; call 3", theirs.display()),
        );

        // Ended with its client: what its sandbox needed goes too.
        drop(clients);
        let runs = data.path().join("runs");
        let gone = (0..50).any(|_| {
            let left = std::fs::read_dir(&runs).map(|entries| entries.count()).unwrap_or(0);
            if left > 0 {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            left == 0
        });
        assert!(gone, "its sandbox's folder outlived it");
    }
}

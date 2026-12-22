//! MCP servers the person sets up (ADR 0224): an agent in a workspace a
//! server is on in gets its tools under the server's own name, through a
//! `silt mcp --server` proxy; a tool that only reads runs, one that may
//! change something waits for the person, and their rules decide the rest.
//! Here `silt mcp` itself is the person's server: its history tools only
//! read, and `silt_message` doesn't.

mod common;

use std::io::Write as _;
use std::process::Stdio;

use common::{Machine, Server, origin};
use serde_json::{Value, json};

fn exchange(machine: &Machine, args: &[String], calls: &[Value]) -> Vec<Value> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut server = machine.command(&args, &[]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("silt mcp runs");
    {
        let mut stdin = server.stdin.take().expect("stdin");
        for (id, call) in calls.iter().enumerate() {
            let mut call = call.clone();
            call["jsonrpc"] = json!("2.0");
            call["id"] = json!(id);
            writeln!(stdin, "{call}").expect("write");
        }
    }
    let output = server.wait_with_output().expect("mcp exits");
    String::from_utf8_lossy(&output.stdout).lines().map(|line| serde_json::from_str(line).expect("json")).collect()
}

fn servers(machine: &Machine) -> Value {
    let config = std::fs::read_to_string(machine.claude_dir.join("mcp-config.json")).expect("Claude got its MCP servers");
    serde_json::from_str::<Value>(&config).expect("json")["mcpServers"].clone()
}

fn args(server: &Value) -> Vec<String> {
    server["args"].as_array().into_iter().flatten().filter_map(|arg| arg.as_str().map(str::to_owned)).collect()
}

fn after(args: &[String], flag: &str) -> String {
    args.iter().skip_while(|arg| *arg != flag).nth(1).cloned().expect(flag)
}

fn text(reply: &Value) -> String {
    reply["result"]["content"].as_array().into_iter().flatten().filter_map(|block| block["text"].as_str()).collect()
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({"method": "tools/call", "params": {"name": tool, "arguments": arguments}})
}

#[test]
fn a_local_server_runs_as_you_or_in_its_own_sandbox_and_local_mcp_became_one() {
    let root = tempfile::tempdir().expect("temp dir");
    let laptop = Machine::without_server(root.path(), "laptop", &origin(root.path()));
    std::fs::create_dir_all(laptop.silt_home.join("plugins")).expect("made");
    let local_mcp = json!([{
        "id": "silt.local-mcp",
        "source": {"type": "shipped"},
        "version": "1.0.0",
        "workspaces": ["default"],
        "settings": {"command": "npx -y @acme/tracker", "hosts": ["api.acme.dev"]},
    }]);
    std::fs::write(laptop.silt_home.join("plugins/installed.json"), local_mcp.to_string()).expect("written");

    laptop.silt(&["mcp-server", "add", "fetch", "--sandboxed", "--host", "example.com", "--", "uvx", "mcp-server-fetch"]);
    laptop.silt(&["mcp-server", "add", "blender", "--", "uvx", "blender-mcp"]);
    let listed = laptop.stdout(&["mcp-server", "list"]);
    let line = |name: &str| listed.lines().find(|line| line.starts_with(&format!("{name}\t"))).unwrap_or_default().to_owned();
    assert!(line("fetch").contains("\tin its own sandbox, reaching example.com\t"), "{listed}");
    assert!(line("blender").contains("\tas you\t"), "{listed}");
    assert!(
        line("tracker").contains("npx -y @acme/tracker\tin its own sandbox, reaching api.acme.dev\tdefault"),
        "Local MCP's server became one, on where it was: {listed}"
    );
    let plugins = std::fs::read_to_string(laptop.silt_home.join("plugins/installed.json")).expect("read");
    assert!(!plugins.contains("silt.local-mcp"), "{plugins}");
    assert!(
        !laptop.run(&["mcp-server", "add", "x", "--host", "example.com", "--", "x"]).status.success(),
        "a host is for a sandbox"
    );
}

#[test]
fn a_server_is_turned_on_in_the_implicit_default_workspace_by_its_name() {
    let root = tempfile::tempdir().expect("temp dir");
    let laptop = Machine::without_server(root.path(), "laptop", &origin(root.path()));
    assert!(!laptop.silt_home.join("workspaces.json").exists(), "only the implicit workspace");
    laptop.silt(&["mcp-server", "add", "blender", "--", "uvx", "blender-mcp"]);
    for asked in ["Default", "default", "DEFAULT"] {
        laptop.silt(&["mcp-server", "disable", "blender", "--workspace", asked]);
        laptop.silt(&["mcp-server", "enable", "blender", "--workspace", asked]);
        let listed = laptop.stdout(&["mcp-server", "list"]);
        assert!(listed.lines().any(|line| line.starts_with("blender\t") && line.ends_with("\tdefault")), "{asked}: {listed}");
    }
    assert!(!laptop.run(&["mcp-server", "enable", "blender", "--workspace", "Work"]).status.success(), "no workspace Work");
}

#[test]
fn an_agent_gets_a_servers_tools_under_its_name_through_silt() {
    let root = tempfile::tempdir().expect("temp dir");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);

    laptop.silt(&["claude"]);
    let first = servers(&laptop);
    assert!(first["history"].is_null(), "no server set up yet: {first}");
    let thread = after(&args(&first["silt"]), "--thread");

    let silt = env!("CARGO_BIN_EXE_silt");
    laptop.silt(&["mcp-server", "add", "history", "--", silt, "mcp", "--thread", &thread]);
    laptop.silt(&["claude"]);
    assert!(servers(&laptop)["history"].is_null(), "on in no workspace until the person picks one");

    laptop.silt(&["mcp-server", "enable", "history", "--workspace", "Default"]);
    laptop.silt(&["claude"]);
    let listed = servers(&laptop);
    let proxy = args(&listed["history"]);
    assert_eq!(after(&proxy, "--server"), "history", "{listed}");
    assert_eq!(after(&proxy, "--token"), after(&args(&listed["silt"]), "--token"), "the run's token");
    let proxy: Vec<String> = proxy.into_iter().collect();

    let replies = exchange(
        &laptop,
        &proxy,
        &[
            json!({"method": "initialize", "params": {"protocolVersion": "2025-06-18"}}),
            json!({"method": "tools/list"}),
            call("silt_history_search", json!({"query": "anything"})),
        ],
    );
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "history", "the server's own name: {}", replies[0]);
    let tools = replies[1]["result"]["tools"].as_array().cloned().unwrap_or_default();
    let search = tools.iter().find(|tool| tool["name"] == "silt_history_search").expect("its own tools, by their own names");
    assert_eq!(search["annotations"]["readOnlyHint"], true, "{search}");
    assert!(replies[2]["result"]["isError"] != true, "a tool that only reads runs: {}", replies[2]);

    // One that may change something waits for the person.
    let answered = std::thread::scope(|scope| {
        let asking = scope.spawn(|| {
            exchange(
                &laptop,
                &proxy,
                &[json!({"method": "tools/list"}), call("silt_message", json!({"agent": "nobody", "text": "hello"}))],
            )
        });
        let approval = (0..150)
            .find_map(|_| {
                let waiting = laptop.web("GET", "/api/approvals", None);
                let found = waiting.as_array().into_iter().flatten().find(|approval| approval["tool"] == "silt_message").cloned();
                if found.is_none() {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                found
            })
            .expect("the call waits for the person");
        assert_eq!((&approval["plugin"], approval["card"].is_null()), (&json!("history"), true), "{approval}");
        assert!(approval["shown"].as_str().unwrap_or_default().contains("hello"), "Silt's own copy of the call: {approval}");
        let answer = json!({"approve": true, "hash": approval["hash"]});
        laptop.web("POST", &format!("/api/approvals/{}", approval["id"]), Some(answer));
        asking.join().expect("the proxy answers")
    });
    assert!(!text(&answered[1]).contains("Waiting for the person"), "approved, it ran: {}", answered[1]);

    // The person's rule wins over the server's annotations.
    laptop.silt(&["mcp-server", "rule", "history", "silt_history_search", "never"]);
    let refused = exchange(&laptop, &proxy, &[call("silt_history_search", json!({"query": "anything"}))]);
    assert_eq!(refused[0]["result"]["isError"], true, "{}", refused[0]);
    assert!(text(&refused[0]).contains("never"), "{}", refused[0]);

    let running = after(&args(&listed["silt"]), "--thread");
    let path = format!("/api/threads/{running}/agent/mcp");
    laptop.web("PUT", &path, Some(json!({"history": false})));
    assert_eq!(laptop.web("GET", &path, None), json!({"history": false}));
    let off = exchange(&laptop, &proxy, &[json!({"method": "tools/list"}), call("silt_history_read", json!({}))]);
    assert_eq!(off[0]["result"]["tools"], json!([]), "{}", off[0]);
    assert_eq!(off[1]["result"]["isError"], true, "{}", off[1]);
    laptop.web("PUT", &path, Some(json!({})));
    let restored = exchange(&laptop, &proxy, &[json!({"method": "tools/list"})]);
    assert_eq!(restored[0]["result"]["tools"], json!(tools));

    // Turned off in the workspace, a run that started with it gets no tools.
    laptop.silt(&["mcp-server", "disable", "history", "--workspace", "Default"]);
    let off = exchange(&laptop, &proxy, &[json!({"method": "tools/list"}), call("silt_history_read", json!({}))]);
    assert_eq!(off[0]["result"]["tools"], json!([]), "{}", off[0]);
    assert_eq!(off[1]["result"]["isError"], true, "{}", off[1]);
    laptop.silt(&["claude"]);
    assert!(servers(&laptop)["history"].is_null(), "and its next start goes without");
}

/// A remote server that takes only an authorization server's tokens, and
/// that authorization server, which takes Silt's client document; on a
/// thread of its own, as long as the test runs.
fn authorization_server() -> String {
    use axum::routing::{get, post};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.set_nonblocking(true).expect("non-blocking");
    let base = format!("http://127.0.0.1:{}", listener.local_addr().expect("address").port());
    let (resource, issuer) = (format!("{base}/.well-known/oauth-protected-resource/mcp"), format!("{base}/as"));
    let app = axum::Router::new()
        .route(
            "/mcp",
            post(move || async move {
                (axum::http::StatusCode::UNAUTHORIZED, [("www-authenticate", format!("Bearer resource_metadata=\"{resource}\""))])
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get({
                let issuer = issuer.clone();
                move || async move { axum::Json(json!({"authorization_servers": [issuer], "scopes_supported": ["read"]})) }
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server/as",
            get(move || async move {
                axum::Json(json!({
                    "issuer": issuer,
                    "authorization_endpoint": format!("{issuer}/authorize"),
                    "token_endpoint": format!("{issuer}/token"),
                    "client_id_metadata_document_supported": true,
                }))
            }),
        );
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("listener");
            let _ = axum::serve(listener, app).await;
        });
    });
    format!("{base}/mcp")
}

#[test]
fn signing_in_to_a_server_opens_its_authorization_page_coming_back_to_the_daemon() {
    let root = tempfile::tempdir().expect("temp dir");
    let origin = origin(root.path());
    let laptop = Machine::without_server(root.path(), "laptop", &origin);
    let url = authorization_server();

    laptop.silt(&["mcp-server", "add", "tracker", "--url", &url, "--oauth"]);
    let listed = laptop.stdout(&["mcp-server", "list"]);
    assert!(listed.contains("needs signing in"), "{listed}");

    let mut signing_in = laptop
        .command(&["mcp-server", "sign-in", "tracker", "--no-browser"], &[])
        .stdout(Stdio::piped())
        .spawn()
        .expect("sign-in runs");
    let mut first = String::new();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(signing_in.stdout.take().expect("stdout")), &mut first)
        .expect("the page to open");
    let _ = signing_in.kill();
    let _ = signing_in.wait();
    let page = first.trim().strip_prefix("Sign in to tracker at: ").unwrap_or_else(|| panic!("{first}\n{}", laptop.daemon_log()));

    let opened = laptop.stdout(&["open", "--no-browser"]);
    let (base, _token) = common::web_ui(&opened);
    let query = page.split_once('?').expect("a query").1;
    let param = |name: &str| {
        query.split('&').find_map(|pair| pair.strip_prefix(&format!("{name}="))).map(str::to_owned).unwrap_or_default()
    };
    assert!(page.starts_with(&url.replace("/mcp", "/as/authorize")), "{page}");
    assert_eq!(param("client_id"), "https%3A%2F%2Furcra.github.io%2Fsilt%2Foauth%2Fclient.json");
    let callback = format!("{base}/oauth/callback").replace(':', "%3A").replace('/', "%2F");
    assert_eq!(param("redirect_uri"), callback, "back to the daemon's own web server");
    assert_eq!(param("code_challenge_method"), "S256");

    let refused = std::process::Command::new("curl")
        .arg("-s")
        .arg(format!("{base}/oauth/callback?state=made-up&code=stolen"))
        .output()
        .expect("curl runs");
    let refused = String::from_utf8_lossy(&refused.stdout);
    assert!(refused.contains("isn't a sign-in Silt is waiting for"), "a state Silt didn't make is refused: {refused}");
}

#[test]
fn servers_in_an_agents_configuration_are_listed_and_imported_without_their_secrets() {
    let root = tempfile::tempdir().expect("temp dir");
    let origin = origin(root.path());
    let server = Server::start(&root.path().join("server"));
    let laptop = Machine::new(root.path(), "laptop", &origin, &server);
    let config = laptop.agents.join("codex/config.toml");
    std::fs::create_dir_all(config.parent().expect("its folder")).expect("folder");
    std::fs::write(&config, "[mcp_servers.docs]\ncommand = \"docs-mcp\"\nenv = { DOCS_TOKEN = \"hunter2\" }\n").expect("written");

    let said = |args: &[&str]| String::from_utf8_lossy(&laptop.silt(args).stdout).into_owned();
    let listed = said(&["mcp-server", "import"]);
    assert!(listed.contains("docs\tdocs-mcp\tCodex: ") && listed.contains("config.toml"), "{listed}");

    let imported = said(&["mcp-server", "import", "docs", "--workspace", "Default"]);
    assert!(imported.contains("docs is set up: docs-mcp") && imported.contains("DOCS_TOKEN"), "{imported}");
    assert!(said(&["mcp-server", "list"]).contains("docs\tdocs-mcp\tas you\tdefault"));
    assert!(said(&["mcp-server", "import"]).contains("set up here already"));
    let kept = std::fs::read_to_string(laptop.silt_home.join("mcp-servers.json")).expect("kept");
    assert!(!kept.contains("hunter2"), "{kept}");
}

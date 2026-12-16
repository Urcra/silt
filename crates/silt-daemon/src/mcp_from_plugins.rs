//! The Local MCP and Remote MCP plugins, which gave way to MCP servers (ADR
//! 0224): each one set up becomes a server, on in the same workspaces, and
//! the plugin is removed.

use std::path::Path;

use serde_json::Value;

use crate::CoreError;
use crate::mcp_servers::{self, McpServer};
use crate::plugins::installed::{self, Installed, PluginSource};

const LOCAL: &str = "silt.local-mcp";
const REMOTE: &str = "silt.remote-mcp";
/// The header a Remote MCP token was sent in.
const AUTHORIZATION: &str = "Authorization";
/// Programs that run a server named after them, rather than being it.
const RUNNERS: &[&str] = &["npx", "pnpx", "bunx", "uvx", "pipx", "node", "deno", "bun", "python", "python3", "uv", "run"];

/// Turns the retired plugins installed here into servers, and removes them;
/// the names of the servers made.
pub fn migrate(data_dir: &Path) -> Result<Vec<String>, CoreError> {
    let all = installed::load(data_dir);
    let retired: Vec<&Installed> = all.iter().filter(|installed| is_retired(installed)).collect();
    if retired.is_empty() {
        return Ok(Vec::new());
    }
    let mut list = mcp_servers::servers(data_dir);
    let mut made = Vec::new();
    let mut tokens_moved = false;
    for installed in &retired {
        let taken: Vec<&str> = list.iter().map(|server| server.name.as_str()).collect();
        let Some(mut server) = server_from(installed, &taken) else { continue };
        if installed.id == REMOTE
            && let Some(token) = token_of(data_dir, installed)
        {
            let kept =
                silt_os::set_secret(&mcp_servers::secret_name(&server.name, AUTHORIZATION), Some(&format!("Bearer {token}")));
            match kept {
                Ok(()) => {
                    server.header_secret.push(AUTHORIZATION.to_owned());
                    tokens_moved = true;
                }
                Err(error) => tracing::warn!(server = %server.name, %error, "Remote MCP's token couldn't be kept for its server"),
            }
        }
        if installed.id == LOCAL {
            keep_its_files(data_dir, &server.name);
        }
        made.push(server.name.clone());
        list.push(server);
    }
    mcp_servers::set_servers(data_dir, &list)?;
    if tokens_moved {
        forget_remote_mcp_secrets(data_dir)?;
    }
    let kept: Vec<Installed> = all.iter().filter(|installed| !is_retired(installed)).cloned().collect();
    installed::save(data_dir, &kept)?;
    for installed in retired {
        let _ = std::fs::remove_dir_all(installed::dir(data_dir, &installed.id));
    }
    Ok(made)
}

fn is_retired(installed: &Installed) -> bool {
    [LOCAL, REMOTE].contains(&installed.id.as_str()) && installed.source == PluginSource::Shipped
}

/// The server a retired plugin set up becomes, named apart from `taken`;
/// `None` for one never set up.
fn server_from(installed: &Installed, taken: &[&str]) -> Option<McpServer> {
    let setting = |key: &str| installed.settings.get(key);
    let mut server = match installed.id.as_str() {
        LOCAL => {
            let words: Vec<String> = match setting("command")? {
                Value::String(line) => line.split_whitespace().map(str::to_owned).collect(),
                Value::Array(words) => words.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                _ => Vec::new(),
            };
            let (program, args) = words.split_first()?;
            McpServer {
                command: Some(program.clone()),
                args: args.to_vec(),
                sandboxed: true,
                hosts: setting("hosts").map(silt_plugin::hosts_in).unwrap_or_default(),
                ..McpServer::default()
            }
        }
        REMOTE => {
            let url = setting("url")?.as_str()?.trim();
            if url.is_empty() {
                return None;
            }
            McpServer { url: Some(url.to_owned()), ..McpServer::default() }
        }
        _ => return None,
    };
    server.workspaces = installed.workspaces.clone();
    server.rules = tool_rules(installed);
    server.name = unique(&offered_name(&server), taken);
    Some(server)
}

/// The person's rules for calling one tool by its name, which a server
/// keeps per tool; a rule for a pattern has no counterpart.
fn tool_rules(installed: &Installed) -> std::collections::BTreeMap<String, silt_plugin::Rule> {
    installed
        .rules
        .iter()
        .filter(|rule| rule.action == "call" && rule.field.as_deref() == Some("tool") && rule.environment.is_none())
        .filter(|rule| rule.source == silt_plugin::RuleSource::Yours && !rule.once)
        .filter_map(|rule| {
            let tool = &rule.pattern.as_ref()?.0;
            (!tool.contains(['*', '?', '['])).then(|| (tool.clone(), rule.rule))
        })
        .collect()
}

/// A name for `server` agents can take, from its host or its program.
pub fn offered_name(server: &McpServer) -> String {
    let raw = match &server.url {
        Some(url) => silt_plugin::hosts_in(&Value::String(url.clone())).first().map(|host| from_host(host)).unwrap_or_default(),
        None => from_command(server.command.as_deref().unwrap_or_default(), &server.args),
    };
    let name: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    let name: String = name.trim_matches(['-', '_']).chars().take(48).collect();
    if mcp_servers::agent_name_ok(&name) { name } else { "mcp".to_owned() }
}

/// `mcp.acme.dev` is `acme`: the host but for its kind and its top level.
fn from_host(host: &str) -> String {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return "remote".to_owned();
    }
    let mut labels: Vec<&str> = host.split('.').filter(|label| !["www", "mcp", "api"].contains(label)).collect();
    if labels.len() > 1 {
        labels.pop();
    }
    labels.last().copied().unwrap_or(host).to_owned()
}

/// `npx -y @acme/mcp-server@1` is `mcp-server`: the program, or what a
/// runner such as `npx` runs.
fn from_command(program: &str, args: &[String]) -> String {
    let base = |word: &str| {
        let last = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let last = last.strip_suffix(".exe").unwrap_or(last);
        // A package's version: `name@1.2`, but not a scope's leading `@`.
        last.rsplit_once('@').filter(|(name, _)| !name.is_empty()).map_or(last, |(name, _)| name).to_owned()
    };
    std::iter::once(program)
        .chain(args.iter().map(String::as_str))
        .filter(|word| !word.starts_with('-'))
        .map(base)
        .find(|word| !RUNNERS.contains(&word.as_str()))
        .unwrap_or_else(|| base(program))
}

/// `name`, or with a number after it when `taken` has it.
fn unique(name: &str, taken: &[&str]) -> String {
    (1..)
        .map(|n| if n == 1 { name.to_owned() } else { format!("{name}-{n}") })
        .find(|candidate| !taken.contains(&candidate.as_str()))
        .unwrap_or_else(|| name.to_owned())
}

/// Remote MCP's token, from the credential it was given.
fn token_of(data_dir: &Path, installed: &Installed) -> Option<String> {
    let name = installed.credential_for("token", None)?;
    installed
        .workspaces
        .iter()
        .map(String::as_str)
        .chain(["*"])
        .find_map(|workspace| crate::credentials::secret_named(data_dir, workspace, name))
}

/// Forgets the token kept as Remote MCP's own, now its server has it.
fn forget_remote_mcp_secrets(data_dir: &Path) -> Result<(), CoreError> {
    let (own, others): (Vec<_>, Vec<_>) =
        crate::credentials::load(data_dir).into_iter().partition(|stored| stored.plugin.as_deref() == Some(REMOTE));
    if own.is_empty() {
        return Ok(());
    }
    for stored in &own {
        let _ = crate::credentials::set_secret(&stored.name, None);
    }
    crate::credentials::save(data_dir, &others)
}

/// Keeps what Local MCP's server wrote in its data folder, as its server's own.
fn keep_its_files(data_dir: &Path, name: &str) {
    let Ok(own) = crate::mcp_sandbox::own_folder(data_dir, name) else { return };
    let old = installed::dir(data_dir, LOCAL).join("data");
    if old.is_dir() && !own.exists() {
        if let Some(parent) = own.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::rename(old, own);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::json;

    use super::*;

    fn plugin(id: &str, settings: Value, workspaces: &[&str]) -> Installed {
        Installed {
            id: id.into(),
            source: PluginSource::Shipped,
            version: "1.0.0".into(),
            granted: BTreeSet::new(),
            workspaces: workspaces.iter().map(|&workspace| workspace.to_owned()).collect(),
            environments: BTreeMap::new(),
            credentials: BTreeMap::new(),
            settings: serde_json::from_value(settings).expect("settings"),
            rules: Vec::new(),
            consented: Vec::new(),
        }
    }

    #[test]
    fn names_come_from_a_servers_host_or_program() {
        let remote = |url: &str| offered_name(&McpServer { url: Some(url.into()), ..McpServer::default() });
        assert_eq!(remote("https://mcp.elevenlabs.io/mcp"), "elevenlabs");
        assert_eq!(remote("https://api.githubcopilot.com/mcp/"), "githubcopilot");
        assert_eq!(remote("http://127.0.0.1:8080/mcp"), "remote");
        let local = |line: &str| {
            let words: Vec<String> = line.split_whitespace().map(str::to_owned).collect();
            offered_name(&McpServer { command: Some(words[0].clone()), args: words[1..].to_vec(), ..McpServer::default() })
        };
        assert_eq!(local("npx -y @acme/mcp-server@1.2"), "mcp-server");
        assert_eq!(local("uvx blender-mcp"), "blender-mcp");
        assert_eq!(local("/usr/local/bin/fs.mcp --root /"), "fs-mcp");
        assert_eq!(unique("fs", &["fs", "fs-2"]), "fs-3");
    }

    #[test]
    fn a_retired_plugin_set_up_becomes_a_server_and_one_never_set_up_none() {
        let mut local = plugin(LOCAL, json!({"command": "npx -y @acme/tracker", "hosts": ["api.acme.dev"]}), &["work"]);
        local.rules.push(silt_plugin::ScopedRule {
            action: "call".into(),
            field: Some("tool".into()),
            pattern: Some(silt_plugin::Glob::new("search")),
            environment: None,
            rule: silt_plugin::Rule::Allow,
            once: false,
            source: silt_plugin::RuleSource::Yours,
        });
        let server = server_from(&local, &["tracker"]).expect("set up");
        assert_eq!(
            server,
            McpServer {
                name: "tracker-2".into(),
                command: Some("npx".into()),
                args: vec!["-y".into(), "@acme/tracker".into()],
                sandboxed: true,
                hosts: vec!["api.acme.dev".into()],
                workspaces: vec!["work".into()],
                rules: BTreeMap::from([("search".to_owned(), silt_plugin::Rule::Allow)]),
                ..McpServer::default()
            }
        );
        let remote = server_from(&plugin(REMOTE, json!({"url": "https://mcp.linear.app/mcp"}), &["*"]), &[]).expect("set up");
        assert_eq!(
            (remote.name.as_str(), remote.url.as_deref(), remote.sandboxed),
            ("linear", Some("https://mcp.linear.app/mcp"), false)
        );
        assert_eq!(remote.workspaces, ["*"]);
        assert_eq!(server_from(&plugin(LOCAL, json!({}), &["work"]), &[]), None);
        assert_eq!(server_from(&plugin(REMOTE, json!({"url": ""}), &[]), &[]), None);
    }

    #[test]
    fn the_retired_plugins_installed_here_become_servers_and_are_removed() {
        let data = tempfile::tempdir().expect("dir");
        let github = plugin("silt.github", json!({}), &["work"]);
        let local = plugin(LOCAL, json!({"command": ["uvx", "blender-mcp"]}), &["work", "personal"]);
        let remote = plugin(REMOTE, json!({}), &[]);
        installed::save(data.path(), &[github.clone(), local, remote]).expect("saved");
        let kept = installed::dir(data.path(), LOCAL).join("data");
        std::fs::create_dir_all(&kept).expect("made");
        std::fs::write(kept.join("config"), "mine").expect("written");

        assert_eq!(migrate(data.path()).expect("migrated"), ["blender-mcp"], "Remote MCP was never set up");
        let servers = mcp_servers::servers(data.path());
        assert_eq!(servers.len(), 1);
        assert!(servers[0].sandboxed && servers[0].on_in("personal") && servers[0].on_in("work"), "{servers:?}");
        assert_eq!(installed::load(data.path()), [github], "both removed, the rest kept");
        assert!(!installed::dir(data.path(), LOCAL).exists() && !installed::dir(data.path(), REMOTE).exists());
        let own = crate::mcp_sandbox::own_folder(data.path(), "blender-mcp").expect("a folder");
        assert_eq!(std::fs::read_to_string(own.join("config")).expect("its files moved"), "mine");
        assert_eq!(migrate(data.path()).expect("again"), Vec::<String>::new(), "once");
    }
}

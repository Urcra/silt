//! The MCP servers agent CLIs' own configuration names, to set up in Silt
//! with their secrets left where they are (ADR 0224).

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;
use silt_agents::McpFormat;

use crate::core::{Core, CoreError};
use crate::design::read_capped;
use crate::mcp_servers::{self, Importable, McpServer, agent_name_ok};

/// The most of a configuration file read: Claude Code's keeps every
/// project's state beside its servers.
const CONFIG_BYTES: u64 = 32 << 20;

impl Core {
    pub(crate) fn mcp_importable(&self) -> Result<Vec<Importable>, CoreError> {
        Ok(importable(&self.data_dir, silt_os::home_dir().as_deref(), &|name| std::env::var(name).ok()))
    }
}

/// The servers agent CLIs' configuration in `home` names, each as it would
/// be set up here. `env` reads the variables that move a CLI's home.
pub fn importable(data_dir: &Path, home: Option<&Path>, env: &dyn Fn(&str) -> Option<String>) -> Vec<Importable> {
    let Some(home) = home else { return Vec::new() };
    let set_up = mcp_servers::servers(data_dir);
    let mut read = HashSet::new();
    let mut found = Vec::new();
    for agent in silt_agents::AGENTS {
        for config in agent.mcp_configs(home, env) {
            if !read.insert(config.path.clone()) {
                continue;
            }
            let Some(text) = read_capped(&config.path, CONFIG_BYTES) else { continue };
            for server in parse(config.format, &text) {
                found.push(Importable {
                    already: set_up.iter().any(|kept| kept.name == server.name),
                    server,
                    agent: agent.display_name().to_owned(),
                    path: config.path.display().to_string(),
                });
            }
        }
    }
    found
}

/// Sets up the servers of `found` named `names`, on in `workspaces`.
pub fn import(
    data_dir: &Path,
    found: &[Importable],
    names: &[String],
    workspaces: &[String],
) -> Result<Vec<McpServer>, CoreError> {
    let mut list = mcp_servers::servers(data_dir);
    let mut added = Vec::new();
    for name in names {
        let importable = found
            .iter()
            .find(|importable| importable.server.name == *name)
            .ok_or_else(|| CoreError::Invalid(format!("no agent's configuration names an MCP server {name}")))?;
        if list.iter().any(|kept| kept.name == *name) {
            return Err(CoreError::Invalid(format!("there's an MCP server {name} already")));
        }
        let server = McpServer { workspaces: workspaces.to_vec(), ..importable.server.clone() };
        list.push(server.clone());
        added.push(server);
    }
    mcp_servers::set_servers(data_dir, &list)?;
    Ok(added)
}

/// The servers a configuration file in `format` names: their names made
/// ones agents take, their variables by name only, and no header.
pub fn parse(format: McpFormat, text: &str) -> Vec<McpServer> {
    let (parsed, key) = match format {
        McpFormat::McpServers => (serde_json::from_str::<Value>(text).ok(), "mcpServers"),
        McpFormat::OpenCode => (serde_json::from_str::<Value>(&without_comments(text)).ok(), "mcp"),
        McpFormat::CodexToml => (toml::from_str::<Value>(text).ok(), "mcp_servers"),
    };
    let Some(Value::Object(entries)) = parsed.and_then(|mut parsed| parsed.get_mut(key).map(Value::take)) else {
        return Vec::new();
    };
    entries.iter().filter_map(|(name, entry)| server_of(format, name, entry)).collect()
}

fn server_of(format: McpFormat, name: &str, entry: &Value) -> Option<McpServer> {
    let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
    let strings = |key: &str| -> Vec<String> {
        entry
            .get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    let names = |key: &str| -> Vec<String> {
        entry.get(key).and_then(Value::as_object).map(|env| env.keys().cloned().collect()).unwrap_or_default()
    };
    let (command, args, url, mut pass_env) = match format {
        McpFormat::McpServers => {
            let url = text("httpUrl").or_else(|| text("serverUrl")).or_else(|| text("url"));
            (text("command"), strings("args"), url, names("env"))
        }
        McpFormat::CodexToml => {
            let mut pass_env = names("env");
            pass_env.extend(strings("env_vars"));
            (text("command"), strings("args"), text("url"), pass_env)
        }
        McpFormat::OpenCode => {
            let mut line = strings("command").into_iter();
            (line.next(), line.collect(), text("url"), names("environment"))
        }
    };
    let mut seen = HashSet::new();
    pass_env.retain(|variable| seen.insert(variable.clone()));
    let remote_ok = url.as_deref().is_none_or(|url| url.starts_with("https://") || url.starts_with("http://"));
    if command.is_some() == url.is_some() || !remote_ok {
        return None;
    }
    Some(McpServer { name: agent_safe(name)?, command, args, url, pass_env, ..McpServer::default() })
}

/// `name` as agents take it: any other character becomes `-`, and one of
/// Silt's own names gets `-mcp`.
fn agent_safe(name: &str) -> Option<String> {
    let safe: String =
        name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '-' }).take(64).collect();
    let safe = if agent_name_ok(&safe) || safe.is_empty() { safe } else { format!("{}-mcp", &safe[..safe.len().min(60)]) };
    agent_name_ok(&safe).then_some(safe)
}

/// JSON with comments and trailing commas, as OpenCode reads it, as JSON.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('"', _) => {
                in_string = true;
                out.push(c);
            }
            ('/', Some('/')) => while chars.next_if(|&next| next != '\n').is_some() {},
            ('/', Some('*')) => {
                chars.next();
                let mut last = ' ';
                for next in chars.by_ref() {
                    if last == '*' && next == '/' {
                        break;
                    }
                    last = next;
                }
            }
            ('}' | ']', _) => {
                let end = out.trim_end().len();
                if out[..end].ends_with(',') {
                    out.remove(end - 1);
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const SECRET: &str = "s3cr3t-value";

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("folder");
        std::fs::write(path, text.replace("SECRET", SECRET)).expect("written");
    }

    fn found<'a>(all: &'a [Importable], agent: &str, name: &str) -> &'a Importable {
        all.iter()
            .find(|found| found.agent == agent && found.server.name == name)
            .unwrap_or_else(|| panic!("{agent}'s {name}: {all:#?}"))
    }

    fn stdio(name: &str, command: &str, args: &[&str], pass_env: &[&str]) -> McpServer {
        McpServer {
            name: name.into(),
            command: Some(command.into()),
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
            pass_env: pass_env.iter().map(|&name| name.to_owned()).collect(),
            ..McpServer::default()
        }
    }

    fn remote(name: &str, url: &str) -> McpServer {
        McpServer { name: name.into(), url: Some(url.into()), ..McpServer::default() }
    }

    #[test]
    fn each_agents_servers_are_found_in_its_home_with_no_secret_copied() {
        let dir = tempfile::tempdir().expect("dir");
        let (home, data) = (dir.path().join("home"), dir.path().join("data"));
        std::fs::create_dir_all(&data).expect("data");
        let codex_home = dir.path().join("codex");
        write(
            &home.join(".claude.json"),
            r#"{"projects": {}, "mcpServers": {
                "linear": {"type": "http", "url": "https://mcp.linear.app/mcp", "headers": {"Authorization": "Bearer SECRET"}},
                "fs": {"command": "fs-mcp", "args": ["--root", "."], "env": {"FS_TOKEN": "SECRET"}},
                "silt": {"command": "not-silt"},
                "my server!": {"url": "https://example.com/mcp"},
                "both": {"command": "x", "url": "https://x.example"},
                "local file": {"url": "file:///etc/passwd"}
            }}"#,
        );
        write(
            &home.join(".gemini/config/mcp_config.json"),
            r#"{"mcpServers": {"elevenlabs": {"serverUrl": "https://api.elevenlabs.io/mcp", "headers": {"xi-api-key": "SECRET"}}}}"#,
        );
        write(
            &home.join(".gemini/settings.json"),
            r#"{"theme": "dark", "mcpServers": {
                "streamed": {"httpUrl": "https://s.example/mcp", "headers": {"Authorization": "SECRET"}},
                "blender": {"command": "uvx", "args": ["blender-mcp"], "env": {"BLENDER_KEY": "SECRET"}}
            }}"#,
        );
        write(
            &codex_home.join("config.toml"),
            r#"model = "o4"
[mcp_servers.docs]
command = "npx"
args = ["-y", "docs-mcp"]
env = { DOCS_TOKEN = "SECRET" }
env_vars = ["DOCS_ORG", "DOCS_TOKEN"]

[mcp_servers.figma]
url = "https://mcp.figma.com/mcp"
bearer_token_env_var = "FIGMA_TOKEN"
http_headers = { "X-Key" = "SECRET" }
"#,
        );
        write(
            &home.join(".copilot/mcp-config.json"),
            r#"{"mcpServers": {"github": {"type": "http", "url": "https://api.githubcopilot.com/mcp/", "headers": {"Authorization": "Bearer SECRET"}, "tools": ["*"]}}}"#,
        );
        write(
            &home.join(".config/opencode/opencode.jsonc"),
            r#"{
                // The person's servers.
                "$schema": "https://opencode.ai/config.json",
                "mcp": {
                    "sentry": {"type": "remote", "url": "https://mcp.sentry.dev/mcp", "headers": {"Authorization": "Bearer SECRET"}},
                    /* local */ "notes": {"type": "local", "command": ["notes-mcp", "--dir", "~/notes//x"], "environment": {"NOTES_KEY": "SECRET"},},
                },
            }"#,
        );
        mcp_servers::set_servers(&data, &[remote("linear", "https://mcp.linear.app/mcp")]).expect("kept");

        let env = |name: &str| (name == "CODEX_HOME").then(|| codex_home.to_string_lossy().into_owned());
        let all = importable(&data, Some(&home), &env);

        let linear = found(&all, "Claude Code", "linear");
        assert_eq!(linear.server, remote("linear", "https://mcp.linear.app/mcp"));
        assert!(linear.already, "set up here already");
        assert_eq!(PathBuf::from(&linear.path), home.join(".claude.json"));
        let fs = found(&all, "Claude Code", "fs");
        assert_eq!(fs.server, stdio("fs", "fs-mcp", &["--root", "."], &["FS_TOKEN"]));
        assert!(!fs.already);
        assert_eq!(
            found(&all, "Claude Code", "silt-mcp").server.command.as_deref(),
            Some("not-silt"),
            "Silt's own name stays Silt's"
        );
        assert_eq!(found(&all, "Claude Code", "my-server-").server.url.as_deref(), Some("https://example.com/mcp"));
        assert!(
            !all.iter().any(|found| ["both", "local-file"].contains(&found.server.name.as_str())),
            "neither one nor the other"
        );

        let elevenlabs = found(&all, "Antigravity CLI", "elevenlabs");
        assert_eq!(elevenlabs.server, remote("elevenlabs", "https://api.elevenlabs.io/mcp"));
        assert_eq!(PathBuf::from(&elevenlabs.path), home.join(".gemini/config/mcp_config.json"));

        assert_eq!(found(&all, "Gemini CLI", "streamed").server, remote("streamed", "https://s.example/mcp"));
        assert_eq!(found(&all, "Gemini CLI", "blender").server, stdio("blender", "uvx", &["blender-mcp"], &["BLENDER_KEY"]));

        let docs = found(&all, "Codex", "docs");
        assert_eq!(docs.server, stdio("docs", "npx", &["-y", "docs-mcp"], &["DOCS_TOKEN", "DOCS_ORG"]));
        assert_eq!(PathBuf::from(&docs.path), codex_home.join("config.toml"), "$CODEX_HOME moves it");
        assert_eq!(found(&all, "Codex", "figma").server, remote("figma", "https://mcp.figma.com/mcp"));

        assert_eq!(found(&all, "GitHub Copilot CLI", "github").server, remote("github", "https://api.githubcopilot.com/mcp/"));

        assert_eq!(found(&all, "OpenCode", "sentry").server, remote("sentry", "https://mcp.sentry.dev/mcp"));
        assert_eq!(
            found(&all, "OpenCode", "notes").server,
            stdio("notes", "notes-mcp", &["--dir", "~/notes//x"], &["NOTES_KEY"])
        );

        let json = serde_json::to_string(&all).expect("json");
        assert!(!json.contains(SECRET), "no secret is copied: {json}");
        assert!(all.iter().all(|found| found.server.header_secret.is_empty() && found.server.header_env.is_empty()));
        assert!(all.iter().all(|found| found.server.workspaces.is_empty() && found.server.pages.is_empty()));
    }

    #[test]
    fn a_clis_home_variable_moves_where_its_servers_are_read() {
        let dir = tempfile::tempdir().expect("dir");
        let (home, data, moved) = (dir.path().join("home"), dir.path().join("data"), dir.path().join("moved"));
        std::fs::create_dir_all(&data).expect("data");
        let servers = r#"{"mcpServers": {"moved": {"url": "https://moved.example/mcp"}}}"#;
        write(&moved.join("claude/.claude.json"), servers);
        write(&moved.join("gemini/.gemini/settings.json"), servers);
        write(&moved.join("copilot/mcp-config.json"), servers);
        write(
            &moved.join("opencode/opencode.json"),
            r#"{"mcp": {"moved": {"type": "remote", "url": "https://moved.example/mcp"}}}"#,
        );
        write(&home.join(".claude.json"), r#"{"mcpServers": {"unmoved": {"url": "https://unmoved.example/mcp"}}}"#);
        let variables = [
            ("CLAUDE_CONFIG_DIR", "claude"),
            ("GEMINI_CLI_HOME", "gemini"),
            ("COPILOT_HOME", "copilot"),
            ("OPENCODE_CONFIG_DIR", "opencode"),
        ];
        let env = |name: &str| {
            variables
                .iter()
                .find(|(variable, _)| *variable == name)
                .map(|(_, dir)| moved.join(dir).to_string_lossy().into_owned())
        };
        let all = importable(&data, Some(&home), &env);
        let agents: Vec<&str> =
            all.iter().filter(|found| found.server.name == "moved").map(|found| found.agent.as_str()).collect();
        assert_eq!(agents, ["Claude Code", "Gemini CLI", "OpenCode", "GitHub Copilot CLI"], "{all:#?}");
        assert!(!all.iter().any(|found| found.server.name == "unmoved"));
    }

    #[test]
    fn importing_sets_up_the_named_servers_on_in_the_workspaces_given() {
        let dir = tempfile::tempdir().expect("dir");
        let found = [Importable {
            server: stdio("fs", "fs-mcp", &[], &["FS_TOKEN"]),
            agent: "Claude Code".into(),
            path: "/h/.claude.json".into(),
            already: false,
        }];
        let added = import(dir.path(), &found, &["fs".into()], &["work".into()]).expect("imported");
        assert_eq!(added[0].workspaces, ["work"]);
        assert_eq!(mcp_servers::servers(dir.path()), added);
        assert!(import(dir.path(), &found, &["fs".into()], &[]).is_err(), "set up already");
        assert!(import(dir.path(), &found, &["other".into()], &[]).is_err(), "no agent names it");
    }

    #[test]
    fn comments_and_trailing_commas_go_but_strings_keep_theirs() {
        let text = "{\"a\": \"x // y /* z */,]\", // gone\n \"b\": [1, 2,], /* gone */ \"c\": \"\\\"//\",}";
        let value: Value = serde_json::from_str(&without_comments(text)).expect("JSON");
        assert_eq!(value, serde_json::json!({"a": "x // y /* z */,]", "b": [1, 2], "c": "\"//"}));
    }
}

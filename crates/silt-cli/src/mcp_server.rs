//! `silt mcp-server`: the MCP servers set up on this machine, whose tools
//! agents in the workspaces each is on in get under its own name, each call
//! through Silt (ADR 0224).

use clap::{Subcommand, ValueEnum};
use exn::{Exn, ResultExt as _};
use silt_daemon::mcp_import;
use silt_daemon::mcp_servers::{self, ConnectorTool, Importable, McpServer};
use silt_daemon::paths;
use silt_daemon::protocol::Request;

use crate::CliError;
use crate::commands::{call, fail};

#[derive(Debug, Subcommand)]
pub enum McpServerCommand {
    /// Set up an MCP server: a remote one by its URL, or a local one by the command after `--`
    Add {
        /// What agents see its tools under, as `mcp__<name>__<tool>`
        name: String,
        /// A remote server's Streamable HTTP address
        #[arg(long, conflicts_with = "command")]
        url: Option<String>,
        /// Turn it on in this workspace, whose agents then get its tools; may be given more than once
        #[arg(long)]
        workspace: Vec<String>,
        /// An environment variable a local server gets, by name; may be given more than once
        #[arg(long = "env", value_name = "NAME")]
        pass_env: Vec<String>,
        /// A local server's command and its arguments
        #[arg(last = true, required_unless_present = "url")]
        command: Vec<String>,
    },
    /// List the MCP servers set up here, and the workspaces each is on in
    List,
    /// Set up servers your agent CLIs' own configuration names, without their secrets; with no names, list them and where each was found
    Import {
        /// The servers to set up, by the names listed
        names: Vec<String>,
        /// Turn them on in this workspace, whose agents then get their tools; may be given more than once
        #[arg(long, requires = "names")]
        workspace: Vec<String>,
    },
    /// List a server's tools and what an agent's call of each does
    Tools { name: String },
    /// Remove an MCP server
    Remove { name: String },
    /// Turn a server on in a workspace, whose agents then get its tools
    Enable {
        name: String,
        #[arg(long)]
        workspace: String,
    },
    /// Turn a server off in a workspace
    Disable {
        name: String,
        #[arg(long)]
        workspace: String,
    },
    /// Choose what an agent's call of one of a server's tools does
    Rule { name: String, tool: String, rule: RuleChoice },
    /// Keep a header a remote server is sent in this machine's keyring, read from stdin
    Secret {
        name: String,
        /// The header, such as `Authorization`
        header: String,
        /// Forget it
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum RuleChoice {
    /// It runs without asking
    Allow,
    /// It waits for your approval
    Ask,
    /// It's refused
    Never,
    /// Allowed when the server marks it as only reading, asked otherwise
    Default,
}

fn core_error(error: silt_daemon::CoreError) -> Exn<CliError> {
    fail(error.to_string())
}

pub fn run(command: McpServerCommand) -> Result<(), Exn<CliError>> {
    let data = paths::data_dir();
    match command {
        McpServerCommand::Add { name, url, workspace, pass_env, command } => {
            let mut list = mcp_servers::servers(&data);
            if list.iter().any(|server| server.name == name) {
                return Err(fail(format!("there's an MCP server {name} already; remove it first to set it up again")));
            }
            let workspaces = workspace.iter().map(|asked| known_workspace(&data, asked)).collect::<Result<Vec<_>, _>>()?;
            let (command, args) = match command.split_first() {
                Some((program, args)) => (Some(program.clone()), args.to_vec()),
                None => (None, Vec::new()),
            };
            let server = McpServer { name: name.clone(), command, args, url, pass_env, workspaces, ..McpServer::default() };
            list.push(server.clone());
            mcp_servers::set_servers(&data, &list).map_err(core_error)?;
            println!("{name} is set up: {}", server.target());
            if server.workspaces.is_empty() {
                println!("Turn it on where agents should get its tools: silt mcp-server enable {name} --workspace <workspace>");
            } else {
                println!("Agents started from now on in {} get its tools as mcp__{name}__…", server.workspaces.join(", "));
            }
        }
        McpServerCommand::List => {
            let list = mcp_servers::servers(&data);
            if list.is_empty() {
                println!("No MCP servers set up here. Add one with `silt mcp-server add <name> --url <url>` or `-- <command>`.");
            }
            for server in list {
                let on =
                    if server.workspaces.is_empty() { "on in no workspace".to_owned() } else { server.workspaces.join(", ") };
                println!("{}\t{}\t{on}", server.name, server.target());
            }
        }
        McpServerCommand::Import { names, workspace } => {
            let found = mcp_import::importable(&data, silt_os::home_dir().as_deref(), &|name| std::env::var(name).ok());
            if names.is_empty() {
                list_importable(&found);
                return Ok(());
            }
            let workspaces = workspace.iter().map(|asked| known_workspace(&data, asked)).collect::<Result<Vec<_>, _>>()?;
            for server in mcp_import::import(&data, &found, &names, &workspaces).map_err(core_error)? {
                let name = &server.name;
                println!("{name} is set up: {}", server.target());
                if !server.pass_env.is_empty() {
                    println!(
                        "  It gets {} from Silt's environment, by name; their values stayed where they were",
                        server.pass_env.join(", ")
                    );
                }
                if server.url.is_some() {
                    println!(
                        "  If it takes a token, keep it in this machine's keyring: silt mcp-server secret {name} Authorization"
                    );
                }
                if server.workspaces.is_empty() {
                    println!(
                        "  Turn it on where agents should get its tools: silt mcp-server enable {name} --workspace <workspace>"
                    );
                }
            }
        }
        McpServerCommand::Tools { name } => {
            let server = find(&data, &name)?;
            let tools: Vec<ConnectorTool> = call(&Request::ConnectorTools { name: name.clone() })?;
            for tool in tools {
                let rule = match server.rule_for(&tool.name, tool.read_only) {
                    silt_plugin::Rule::Allow => "allowed",
                    silt_plugin::Rule::Ask => "asked",
                    silt_plugin::Rule::Never => "never",
                };
                let kind = if tool.read_only { "reads" } else { "acts" };
                println!(
                    "{}\t{kind}\t{rule}\t{}",
                    tool.name,
                    tool.description.unwrap_or_default().lines().next().unwrap_or_default()
                );
            }
        }
        McpServerCommand::Remove { name } => {
            let mut list = mcp_servers::servers(&data);
            let before = list.len();
            list.retain(|server| server.name != name);
            if list.len() == before {
                return Err(fail(format!("no MCP server {name}")));
            }
            mcp_servers::set_servers(&data, &list).map_err(core_error)?;
            println!("{name} is removed");
        }
        McpServerCommand::Enable { name, workspace } => {
            let workspace = known_workspace(&data, &workspace)?;
            mcp_servers::update(&data, &name, |server| {
                if !server.workspaces.contains(&workspace) {
                    server.workspaces.push(workspace.clone());
                }
            })
            .map_err(core_error)?;
            println!("{name} is on in {workspace}: agents started there from now on get its tools");
        }
        McpServerCommand::Disable { name, workspace } => {
            let workspace = known_workspace(&data, &workspace)?;
            mcp_servers::update(&data, &name, |server| server.workspaces.retain(|on| on != &workspace)).map_err(core_error)?;
            println!("{name} is off in {workspace}");
        }
        McpServerCommand::Rule { name, tool, rule } => {
            let chosen = match rule {
                RuleChoice::Allow => Some(silt_plugin::Rule::Allow),
                RuleChoice::Ask => Some(silt_plugin::Rule::Ask),
                RuleChoice::Never => Some(silt_plugin::Rule::Never),
                RuleChoice::Default => None,
            };
            mcp_servers::update(&data, &name, |server| match chosen {
                Some(rule) => {
                    server.rules.insert(tool.clone(), rule);
                }
                None => {
                    server.rules.remove(&tool);
                }
            })
            .map_err(core_error)?;
            println!(
                "{name}'s {tool}: {}",
                rule.to_possible_value().map(|value| value.get_name().to_owned()).unwrap_or_default()
            );
        }
        McpServerCommand::Secret { name, header, remove } => {
            let value = if remove {
                None
            } else {
                let mut secret = String::new();
                std::io::Read::read_to_string(&mut std::io::stdin(), &mut secret)
                    .or_raise(|| CliError("cannot read the secret".into()))?;
                let secret = secret.trim().to_owned();
                if secret.is_empty() {
                    return Err(fail("give the header's value on stdin"));
                }
                Some(secret)
            };
            mcp_servers::set_connector_secret(&data, &name, &header, value.as_deref()).map_err(core_error)?;
            println!("{name}'s {header} is {}", if remove { "forgotten" } else { "kept in this machine's keyring" });
        }
    }
    Ok(())
}

fn list_importable(found: &[Importable]) {
    if found.is_empty() {
        println!("No agent CLI's configuration here names an MCP server.");
        return;
    }
    for importable in found {
        let already = if importable.already { "\tset up here already" } else { "" };
        let Importable { server, agent, path, .. } = importable;
        println!("{}\t{}\t{agent}: {path}{already}", server.name, server.target());
    }
    if found.iter().any(|importable| !importable.already) {
        println!("Set them up with `silt mcp-server import <name>… --workspace <workspace>`.");
    }
}

fn find(data: &std::path::Path, name: &str) -> Result<McpServer, Exn<CliError>> {
    mcp_servers::servers(data).into_iter().find(|server| server.name == name).ok_or_else(|| fail(format!("no MCP server {name}")))
}

/// `asked` as a workspace's id, by its id or its name, or `*` for every one.
fn known_workspace(data: &std::path::Path, asked: &str) -> Result<String, Exn<CliError>> {
    if asked == "*" {
        return Ok(asked.to_owned());
    }
    let all = silt_daemon::workspaces::load(data).map(|all| all.workspaces).unwrap_or_default();
    if all.is_empty() && asked == "default" {
        return Ok(asked.to_owned());
    }
    all.iter()
        .find(|workspace| workspace.id.as_str() == asked || workspace.name == asked)
        .map(|workspace| workspace.id.as_str().to_owned())
        .ok_or_else(|| fail(format!("no workspace {asked}; `silt workspace list` names them")))
}

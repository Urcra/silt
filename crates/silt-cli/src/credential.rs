//! `silt credential`: credentials Silt's gateway adds on the way out for a
//! workspace's sandboxed agents (ADR 0093), which never see them; and those
//! a person hands the agent, which holds them (ADR 0170).

use std::io::Read as _;

use clap::Subcommand;
use exn::{Exn, ResultExt as _};
use silt_daemon::credentials::{self, Source, StoredCredential};
use silt_daemon::handed::{self, HandedCredential, HandedFile};
use silt_daemon::paths;
use silt_daemon::protocol::{CredentialsView, Request};

use crate::CliError;
use crate::commands::{call, fail, is_running};

#[derive(Debug, Subcommand)]
pub enum CredentialCommand {
    /// Add one; the secret is read from stdin, unless `--command` prints it
    Add {
        /// Its name, such as `work-github`
        name: String,
        /// The workspace whose agents it's for, by id
        #[arg(long)]
        workspace: String,
        /// The host it's sent to, or `*.example.com` for a domain
        #[arg(long)]
        host: String,
        /// Only requests whose path starts with it
        #[arg(long, default_value = "/")]
        path: String,
        /// The header it goes in
        #[arg(long, default_value = "authorization")]
        header: String,
        /// Put before the secret in the header, such as `Bearer` or `token`
        #[arg(long, default_value = "")]
        scheme: String,
        /// A command run on this machine, outside the sandbox, that prints the secret when a run starts, such as `gh auth token`
        #[arg(long)]
        command: Option<String>,
        /// A variable the sandbox gets a placeholder in, for tools that want one before they send anything, such as `GH_TOKEN`
        #[arg(long)]
        placeholder: Option<String>,
    },
    /// Hand the agent files it holds itself, such as a lab's shared SSH key: every sandboxed run in the workspace can read them, and use them wherever its network reaches
    Hand {
        /// Its name, such as `lab-ssh`
        name: String,
        /// The workspace whose agents hold it, by id
        #[arg(long)]
        workspace: String,
        /// `<path in the sandbox>=<file>`, such as `~/.ssh/id_ed25519=./lab-key`; read now and kept in the keyring. Give it again for each file
        #[arg(long)]
        file: Vec<String>,
        /// `<path in the sandbox>=<command>`, a command run on this machine, outside the sandbox, that prints the file as each run starts. Give it again for each file
        #[arg(long)]
        command: Vec<String>,
    },
    /// List them, without their secrets, and those a workspace's rules expect handed to the agent that aren't
    List,
    /// Remove one, and its secret from the keyring
    Remove { name: String },
}

/// What's handed over: never the person's own, which sign as them anywhere.
const HAND_WARNING: &str = "the workspace's sandboxed agents hold it: they can read it, use it, and send it anywhere their network reaches. Hand over only what's meant to be shared, such as a lab's key, never your own";

/// `<path in the sandbox>=<rest>`, split on the first `=`, the path checked.
fn placed<'a>(given: &'a str, flag: &str, home: Option<&std::path::Path>) -> Result<(String, &'a str), Exn<CliError>> {
    let (at, rest) = given.split_once('=').filter(|(at, rest)| !at.is_empty() && !rest.is_empty()).ok_or_else(|| {
        fail(format!("give --{flag} as <path in the sandbox>={}", if flag == "file" { "<file>" } else { "<command>" }))
    })?;
    silt_workspace::handed_at(at, home).map_err(|why| fail(format!("{at}: {why}")))?;
    Ok((at.to_owned(), rest))
}

fn hand(
    data: &std::path::Path,
    name: String,
    workspace: String,
    files: &[String],
    commands: &[String],
) -> Result<(), Exn<CliError>> {
    // It names the run's copies.
    if name.is_empty()
        || !name.chars().all(|char| char.is_ascii_alphanumeric() || matches!(char, '-' | '_' | '.'))
        || name.starts_with('.')
    {
        return Err(fail(format!("{name:?} isn't a credential's name: letters, digits, `-`, `_` and `.` only")));
    }
    if files.is_empty() && commands.is_empty() {
        return Err(fail("give at least one --file or --command"));
    }
    let home = silt_os::home_dir();
    let mut given = Vec::new();
    for file in files {
        let (at, path) = placed(file, "file", home.as_deref())?;
        let content = std::fs::read(path).or_raise(|| CliError(format!("cannot read {path}")))?;
        if content.is_empty() {
            return Err(fail(format!("{path} is empty")));
        }
        given.push((at, Some(content), Source::Keyring));
    }
    for command in commands {
        let (at, command) = placed(command, "command", home.as_deref())?;
        given.push((at, None, Source::Command { argv: command.split_whitespace().map(str::to_owned).collect() }));
    }
    let mut seen = std::collections::BTreeSet::new();
    if let Some((at, _, _)) = given.iter().find(|(at, _, _)| !seen.insert(at.as_str())) {
        return Err(fail(format!("{at} is given twice")));
    }
    for (index, (_, content, _)) in given.iter().enumerate() {
        if let Some(content) = content {
            handed::set_content(&name, index, Some(content)).map_err(|error| fail(error.to_string()))?;
        }
    }
    let mut all = handed::load(data);
    all.push(HandedCredential {
        name: name.clone(),
        workspace: workspace.clone(),
        files: given.into_iter().map(|(at, _, source)| HandedFile { at, source }).collect(),
    });
    handed::save(data, &all).map_err(|error| fail(error.to_string()))?;
    eprintln!("silt: {name} is handed to the agent in {workspace}: {HAND_WARNING}");
    println!("handed {name} to {workspace}'s sandboxed agents");
    Ok(())
}

fn list(
    gateway: &[StoredCredential],
    handed: &[HandedCredential],
    expected: &[handed::ExpectedView],
    refused: &[(String, String)],
) {
    if gateway.is_empty() && handed.is_empty() && expected.is_empty() {
        println!("no credentials; `silt credential add` adds one");
    }
    for stored in gateway {
        let placeholder =
            stored.placeholder.as_ref().map(|name| format!(" · sandbox sees {name}=silt-placeholder")).unwrap_or_default();
        println!(
            "{}  {} {}{} · {} · from {}{placeholder}",
            stored.name,
            stored.workspace,
            stored.host,
            stored.path,
            stored.header,
            handed::source_text(&stored.source)
        );
    }
    for stored in handed {
        let files: Vec<String> =
            stored.files.iter().map(|file| format!("{} from {}", file.at, handed::source_text(&file.source))).collect();
        println!("{}  {} · the agent holds this · {}", stored.name, stored.workspace, files.join(", "));
        if let Some((_, why)) = refused.iter().find(|(name, _)| *name == stored.name) {
            println!("  not handed: {why}");
        }
    }
    for missing in expected {
        println!("{}  {} · expected, missing: {}", missing.name, missing.workspace, missing.about);
        println!(
            "  `silt credential hand {} --workspace {} --file <path in the sandbox>=<file>` adds it",
            missing.name, missing.workspace
        );
    }
}

pub fn run(command: CredentialCommand) -> Result<(), Exn<CliError>> {
    let data = paths::data_dir();
    let mut all = credentials::load(&data);
    match command {
        CredentialCommand::Add { name, workspace, host, path, header, scheme, command, placeholder } => {
            taken(&data, &all, &name)?;
            let source = match command {
                Some(command) => Source::Command { argv: command.split_whitespace().map(str::to_owned).collect() },
                None => {
                    let mut secret = String::new();
                    std::io::stdin().read_to_string(&mut secret).or_raise(|| CliError("cannot read the secret".into()))?;
                    let secret = secret.trim();
                    if secret.is_empty() {
                        return Err(fail("give the secret on stdin, or `--command` that prints it"));
                    }
                    credentials::set_secret(&name, Some(secret)).map_err(|error| fail(error.to_string()))?;
                    Source::Keyring
                }
            };
            all.push(StoredCredential {
                name: name.clone(),
                workspace,
                host: host.clone(),
                path,
                header,
                scheme,
                source,
                placeholder,
                plugin: None,
            });
            credentials::save(&data, &all).map_err(|error| fail(error.to_string()))?;
            println!("added {name}: Silt's gateway adds it to requests for {host} from the workspace's sandboxed agents");
        }
        CredentialCommand::Hand { name, workspace, file, command } => {
            taken(&data, &all, &name)?;
            hand(&data, name, workspace, &file, &command)?;
        }
        CredentialCommand::List => {
            let stored = handed::load(&data);
            // The workspaces' rules are the daemon's, as their org's policy is.
            let view: Option<CredentialsView> = is_running().then(|| call(&Request::Credentials).ok()).flatten();
            let (expected, refused): (Vec<handed::ExpectedView>, Vec<(String, String)>) =
                view.map_or_else(Default::default, |view| {
                    let refused = view.handed.into_iter().filter_map(|shown| Some((shown.name, shown.refused?))).collect();
                    (view.expected, refused)
                });
            all.retain(|stored| stored.plugin.is_none());
            list(&all, &stored, &expected, &refused);
        }
        CredentialCommand::Remove { name } => {
            let mut stored = handed::load(&data);
            if let Some(index) = stored.iter().position(|handed| handed.name == name) {
                let removed = stored.remove(index);
                handed::save(&data, &stored).map_err(|error| fail(error.to_string()))?;
                for (index, file) in removed.files.iter().enumerate() {
                    if file.source == Source::Keyring {
                        let _ = handed::set_content(&name, index, None);
                    }
                }
                println!("removed {name}; runs started from now don't get it");
                return Ok(());
            }
            let before = all.len();
            all.retain(|stored| stored.name != name);
            if all.len() == before {
                return Err(fail(format!("no credential called {name}")));
            }
            credentials::save(&data, &all).map_err(|error| fail(error.to_string()))?;
            let _ = credentials::set_secret(&name, None);
            println!("removed {name}");
        }
    }
    Ok(())
}

/// Names are one namespace, whichever kind each is.
fn taken(data: &std::path::Path, gateway: &[StoredCredential], name: &str) -> Result<(), Exn<CliError>> {
    if gateway.iter().any(|stored| stored.name == name) || handed::load(data).iter().any(|handed| handed.name == name) {
        return Err(fail(format!("there's already a credential called {name}; remove it first")));
    }
    Ok(())
}

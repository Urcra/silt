//! `silt account`: an agent signed in more than once, such as your own
//! Antigravity and your employer's, each in a home of its own (ADR 0230).

use std::path::PathBuf;

use clap::Subcommand;
use exn::Exn;
use silt_daemon::protocol::{AccountsView, Request};
use silt_daemon::{accounts, paths};
use silt_workspace::{Account, AccountName, Accounts, AgentKey, ApiKey, Colour};

use crate::CliError;
use crate::commands::{call, fail, is_running};

#[derive(Debug, Subcommand)]
pub enum AccountCommand {
    /// Add one: an agent's account by name, such as `agy:acme`, in a home Silt keeps unless `--home` names one. Every workspace may use it until its rules say otherwise
    Add {
        /// `<agent>:<name>`, such as `agy:acme` or `claude:acme`
        account: String,
        /// What the picker shows; its name when unset
        #[arg(long)]
        label: Option<String>,
        /// Its icon's colour: slate, olive, rust or honey; that of your other accounts by its name when unset
        #[arg(long)]
        colour: Option<Colour>,
        /// A folder you already have, such as `~/.config/work/claude`, instead of one Silt keeps
        #[arg(long)]
        home: Option<PathBuf>,
        /// It signs in with a model API key, read now from stdin and kept in the keyring
        #[arg(long, conflicts_with = "key_command")]
        key: bool,
        /// It signs in with the model API key this command prints as each run starts, such as `op read op://work/gemini/key`
        #[arg(long)]
        key_command: Option<String>,
        /// The variable the agent reads the key from; the first it reads when unset, such as `GEMINI_API_KEY`
        #[arg(long)]
        key_variable: Option<String>,
    },
    /// Keep a new model API key for an account that signs in with one, read from stdin
    Key {
        /// `<agent>:<name>`
        account: String,
    },
    /// List them, each with its home, where it's the default and whether it's signed in
    List,
    /// Remove one; its home, if Silt keeps it, stays on disk
    Remove {
        /// `<agent>:<name>`
        account: String,
    },
    /// Run the agent in the account's home, to sign it in there
    SignIn {
        /// `<agent>:<name>`
        account: String,
    },
}

pub fn run(command: AccountCommand) -> Result<(), Exn<CliError>> {
    match command {
        AccountCommand::Add { account, label, colour, home, key, key_command, key_variable } => {
            let (agent, name) = parse(&account)?;
            let mut all = current()?;
            let home = home.map(expand).transpose()?;
            let colour = colour.or_else(|| all.colour_for(&name));
            let label = label.unwrap_or_else(|| name.to_string());
            let api_key = match (key, key_command) {
                (true, _) => Some(ApiKey::Keyring { variable: key_variable }),
                (false, Some(command)) => Some(ApiKey::Command { command, variable: key_variable }),
                (false, None) => None,
            };
            let with_key = api_key.is_some();
            let added = Account { agent: agent.clone(), name: name.clone(), label, colour, home, api_key };
            let account = added.key();
            if key {
                keep_key(&account, &read_key()?)?;
            }
            all.add(added).map_err(|error| fail(error.to_string()))?;
            store(all)?;
            if with_key {
                println!("added {account}, which signs in with its key");
            } else {
                println!("added {account}; `silt account sign-in {account}` signs it in");
            }
            Ok(())
        }
        AccountCommand::Key { account } => {
            let (agent, name) = parse(&account)?;
            let all = current()?;
            let found = all.get(&agent, &name).ok_or_else(|| fail(format!("there's no account {account}")))?;
            if !matches!(found.api_key, Some(ApiKey::Keyring { .. })) {
                return Err(fail(format!("{account} doesn't keep a key in the keyring")));
            }
            keep_key(&found.key(), &read_key()?)?;
            println!("kept {account}'s key");
            Ok(())
        }
        AccountCommand::List => {
            let view = view()?;
            if let Some(error) = &view.error {
                eprintln!("silt: {error}");
            }
            if view.accounts.is_empty() {
                println!("each agent has only its own account; `silt account add agy:acme` adds another");
                return Ok(());
            }
            for account in &view.accounts {
                let signed = match account.signed_in {
                    Some(true) => "signed in",
                    Some(false) => "not signed in",
                    None => "sign-in unknown",
                };
                let default_in = if account.default_in.is_empty() {
                    String::new()
                } else {
                    format!(", default in {}", account.default_in.join(", "))
                };
                println!(
                    "{}:{}  {} · {}  {}  ({signed}{default_in})",
                    account.agent, account.name, account.agent_name, account.label, account.home
                );
            }
            Ok(())
        }
        AccountCommand::Remove { account } => {
            let (agent, name) = parse(&account)?;
            let mut all = current()?;
            let removed = all.remove(&agent, &name).map_err(|error| fail(error.to_string()))?;
            store(all)?;
            println!("removed {}", removed.key());
            Ok(())
        }
        AccountCommand::SignIn { account } => {
            let (agent, name) = parse(&account)?;
            let all = current()?;
            if all.get(&agent, &name).is_some_and(|found| found.api_key.is_some()) {
                return Err(fail(format!("{account} signs in with its key; `silt account key {account}` changes it")));
            }
            let adapter = accounts::adapter(&agent).ok_or_else(|| fail(format!("no agent {agent}")))?;
            let env = accounts::env_for(&paths::data_dir(), &all, &agent, &name).map_err(|error| fail(error.to_string()))?;
            eprintln!("silt: starting {} in {account}'s home: sign in, then quit it", adapter.display_name());
            let status = std::process::Command::new(adapter.command())
                .envs(env)
                .status()
                .map_err(|error| fail(format!("could not run {}: {error}", adapter.command())))?;
            if !status.success() {
                return Err(fail(format!("{} ended with {status}", adapter.command())));
            }
            Ok(())
        }
    }
}

/// `agy:acme` as its agent and its name.
fn parse(account: &str) -> Result<(AgentKey, AccountName), Exn<CliError>> {
    let (agent, name) = account
        .split_once(':')
        .ok_or_else(|| fail(format!("give the account as <agent>:<name>, such as agy:acme, not {account}")))?;
    let agent = AgentKey::new(agent);
    if !accounts::adapter(&agent).is_some_and(accounts::takes_accounts) {
        return Err(fail(format!("no agent {agent}; claude, codex, qudiks, copilot, gemini, agy and opencode take accounts")));
    }
    let name = AccountName::new(name).map_err(|error| fail(error.to_string()))?;
    Ok((agent, name))
}

fn expand(path: PathBuf) -> Result<PathBuf, Exn<CliError>> {
    let path = match path.strip_prefix("~") {
        Ok(rest) => silt_os::home_dir().ok_or_else(|| fail("no home folder"))?.join(rest),
        Err(_) => path,
    };
    if !path.is_absolute() {
        return Err(fail(format!("give the home as an absolute path, not {}", path.display())));
    }
    Ok(path)
}

/// The key on stdin, its line ending left out.
fn read_key() -> Result<String, Exn<CliError>> {
    let mut key = String::new();
    std::io::stdin().read_line(&mut key).map_err(|error| fail(format!("couldn't read the key: {error}")))?;
    let key = key.trim().to_owned();
    if key.is_empty() {
        return Err(fail("give the key on stdin"));
    }
    Ok(key)
}

fn keep_key(account: &AgentKey, secret: &str) -> Result<(), Exn<CliError>> {
    if is_running() {
        call::<String>(&Request::SetAccountKey { account: account.to_string(), secret: Some(secret.to_owned()) }).map(drop)
    } else {
        accounts::set_key(account, Some(secret)).map_err(|error| fail(error.to_string()))
    }
}

fn current() -> Result<Accounts, Exn<CliError>> {
    accounts::load(&paths::data_dir()).map_err(fail)
}

/// Saves them through the daemon when one runs, so it shares their homes
/// with the adapters at once.
fn store(all: Accounts) -> Result<(), Exn<CliError>> {
    if is_running() {
        call::<String>(&Request::SetAccounts { accounts: all }).map(drop)
    } else {
        silt_daemon::accounts::save_here(&paths::data_dir(), &all).map_err(|error| fail(error.to_string()))
    }
}

fn view() -> Result<AccountsView, Exn<CliError>> {
    if is_running() {
        return call::<AccountsView>(&Request::Accounts);
    }
    let all = current()?;
    Ok(AccountsView {
        accounts: all
            .accounts
            .iter()
            .map(|account| silt_daemon::protocol::AccountView {
                agent: account.agent.to_string(),
                agent_name: accounts::adapter(&account.agent).map_or_else(String::new, |agent| agent.display_name().to_owned()),
                name: account.name.to_string(),
                label: account.label.clone(),
                colour: account.colour,
                home: accounts::home(&paths::data_dir(), account).to_string_lossy().into_owned(),
                managed: account.home.is_none(),
                signed_in: accounts::signed_in(&paths::data_dir(), account),
                apart: String::new(),
                default_in: Vec::new(),
                refused_in: Vec::new(),
                api_key: account.api_key.as_ref().map(|_| "key".to_owned()),
                sign_in: None,
                stored: Some(account.clone()),
            })
            .collect(),
        only_default: Vec::new(),
        agents: Vec::new(),
        key_only: Vec::new(),
        error: None,
    })
}

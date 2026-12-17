//! The agent accounts kept on this machine (ADR 0230): `accounts.json`,
//! each account's home, the variables that put an agent in it, and the
//! account a start runs on.

use std::path::{Path, PathBuf};

use silt_agents::Agent;
use silt_workspace::{Account, AccountName, Accounts, AgentKey, Pick, Policy, agent_key, list_allows};

use crate::core::{Core, CoreError};

const FILE: &str = "accounts.json";
/// Where the homes of accounts Silt keeps are, in its data.
const HOMES: &str = "accounts";
/// The account a run is on, in its environment, for its hooks to tell the
/// capture step (ADR 0018).
pub const ACCOUNT_VARIABLE: &str = "SILT_ACCOUNT";

/// The accounts kept in `data_dir`: none besides each agent's `default`
/// when there's no file. An unreadable file is an error, never overwritten,
/// so the person can fix it.
pub fn load(data_dir: &Path) -> Result<Accounts, String> {
    let bytes = match std::fs::read(data_dir.join(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Accounts::default()),
        Err(error) => return Err(format!("couldn't read {}: {error}", data_dir.join(FILE).display())),
    };
    let accounts: Accounts =
        serde_json::from_slice(&bytes).map_err(|error| format!("couldn't read {}: {error}", data_dir.join(FILE).display()))?;
    accounts.check().map_err(|error| format!("{}: {error}", data_dir.join(FILE).display()))?;
    Ok(accounts)
}

/// Saves them without a daemon, for the command line.
pub fn save_here(data_dir: &Path, accounts: &Accounts) -> Result<(), String> {
    save(data_dir, accounts).map_err(|error| error.to_string())
}

pub(crate) fn save(data_dir: &Path, accounts: &Accounts) -> Result<(), CoreError> {
    accounts.check().map_err(|error| CoreError::Invalid(error.to_string()))?;
    let bytes = serde_json::to_vec_pretty(accounts).map_err(std::io::Error::other)?;
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join(FILE);
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

/// An account's home: the folder it names, else Silt's for it.
pub fn home(data_dir: &Path, account: &Account) -> PathBuf {
    account.home_or(data_dir.join(HOMES).join(account.agent.as_str()).join(account.name.as_str()))
}

/// The command-line adapter rules know as `key`, whose variables put an
/// agent in an account's home, for its CLI and for its ACP adapter alike.
pub fn adapter(key: &AgentKey) -> Option<&'static dyn Agent> {
    silt_agents::AGENTS.into_iter().find(|agent| agent_key(agent.id()) == key.agent())
}

/// Each variable an adapter puts an account's home in, with its agent.
pub fn home_variables() -> Vec<(&'static str, AgentKey)> {
    silt_agents::AGENTS
        .into_iter()
        .flat_map(|agent| {
            agent.account_env(Path::new("")).into_iter().map(move |(variable, _)| (variable, agent_key(agent.id())))
        })
        .collect()
}

/// The variables that put the agent `key` in `name`'s home, its home made
/// first: none for its `default`, whose home is wherever the process's
/// variables point it. Every run is told its account, for its hooks.
pub fn env_for(
    data_dir: &Path,
    accounts: &Accounts,
    key: &AgentKey,
    name: &AccountName,
) -> Result<Vec<(String, String)>, CoreError> {
    let told = (ACCOUNT_VARIABLE.to_owned(), name.to_string());
    if name.is_default() {
        return Ok(vec![told]);
    }
    let account = accounts
        .get(&key.agent(), name)
        .ok_or_else(|| CoreError::Invalid(format!("there's no account {}", AgentKey::for_account(key, name))))?;
    let variables = adapter(key).map(|agent| agent.account_env(&home(data_dir, account))).unwrap_or_default();
    if variables.is_empty() {
        return Err(CoreError::Invalid(format!("{key} can't run in an account's home; its accounts sign in with a key")));
    }
    if account.home.is_none() {
        std::fs::create_dir_all(home(data_dir, account))?;
    }
    Ok(variables
        .into_iter()
        .map(|(variable, folder)| (variable.to_owned(), folder.to_string_lossy().into_owned()))
        .chain(std::iter::once(told))
        .collect())
}

/// Whether `account` is signed in here, where its agent keeps its sign-in
/// in files Silt can see; unknown for one kept in a keyring.
pub fn signed_in(data_dir: &Path, account: &Account) -> Option<bool> {
    let agent = adapter(&account.agent)?;
    let user_home = silt_os::home_dir()?;
    let variables: Vec<(&str, PathBuf)> = agent.account_env(&home(data_dir, account));
    let env = |name: &str| {
        variables.iter().find(|(variable, _)| *variable == name).map(|(_, folder)| folder.to_string_lossy().into_owned())
    };
    let files = agent.sign_in(&user_home, &env);
    (!files.is_empty()).then(|| files.iter().any(|file| file.exists()))
}

/// Whether `policy`'s Agents rule lets `key` run on `name`.
pub fn allowed(policy: &Policy, key: &AgentKey, name: &AccountName) -> bool {
    policy.agents.as_ref().is_none_or(|list| list_allows(list, key, Some(name)))
}

/// The account `key` starts on under `policy`, as [`Accounts::pick`]
/// decides with the workspace's default.
pub fn pick(
    accounts: &Accounts,
    key: &AgentKey,
    policy: &Policy,
    workspace_default: Option<&AccountName>,
    named: Option<&AccountName>,
    caller: Option<&AccountName>,
) -> Result<AccountName, CoreError> {
    accounts
        .pick(&key.agent(), Pick { named, caller, workspace_default }, |name| allowed(policy, key, name))
        .map_err(|refusal| CoreError::Invalid(refusal.to_string()))
}

/// An account name from a request, checked.
pub fn named(name: Option<&str>) -> Result<Option<AccountName>, CoreError> {
    name.map(AccountName::new).transpose().map_err(|error| CoreError::Invalid(error.to_string()))
}

impl Core {
    /// The accounts on this machine, read again each time: the file is
    /// small, and either side of the daemon may need it (ADR 0169).
    pub(crate) fn accounts(&self) -> Result<Accounts, CoreError> {
        load(&self.data_dir).map_err(CoreError::Invalid)
    }

    /// The accounts, each with where it's used and whether it's signed in.
    pub(crate) fn accounts_view(&self) -> crate::protocol::AccountsView {
        let (accounts, error) = match self.accounts() {
            Ok(accounts) => (accounts, None),
            Err(error) => (Accounts::default(), Some(error.to_string())),
        };
        let all = self.workspaces();
        let user_home = silt_os::home_dir().unwrap_or_default();
        let mut views = Vec::new();
        for agent in silt_agents::AGENTS {
            let key = agent_key(agent.id());
            if agent.account_env(Path::new("")).is_empty() {
                continue;
            }
            let own: Vec<&Account> = accounts.of(&key).collect();
            if own.is_empty() {
                continue;
            }
            let used = |name: &AccountName| {
                let default_in = all
                    .workspaces
                    .iter()
                    .filter(|workspace| workspace.defaults.accounts.get(&key) == Some(name))
                    .map(|workspace| workspace.name.clone())
                    .collect();
                let refused_in = all
                    .workspaces
                    .iter()
                    .filter(|workspace| !allowed(&self.effective_policy(workspace), &key, name))
                    .map(|workspace| workspace.name.clone())
                    .collect();
                (default_in, refused_in)
            };
            let apart = match agent.sign_in_apart() {
                silt_agents::SignInApart::Yes => "yes",
                silt_agents::SignInApart::Unchecked => "unchecked",
                silt_agents::SignInApart::No => "no",
            };
            let default = AccountName::default_account();
            let default_home = agent.homes(&user_home, &|name| std::env::var(name).ok()).into_iter().next().unwrap_or_default();
            let default_files = agent.sign_in(&user_home, &|name| std::env::var(name).ok());
            let (default_in, refused_in) = used(&default);
            views.push(crate::protocol::AccountView {
                agent: key.to_string(),
                agent_name: agent.display_name().to_owned(),
                name: default.to_string(),
                label: "Your own".into(),
                colour: None,
                home: default_home.to_string_lossy().into_owned(),
                managed: false,
                signed_in: (!default_files.is_empty()).then(|| default_files.iter().any(|file| file.exists())),
                apart: apart.into(),
                default_in,
                refused_in,
            });
            for account in own {
                let (default_in, refused_in) = used(&account.name);
                views.push(crate::protocol::AccountView {
                    agent: key.to_string(),
                    agent_name: agent.display_name().to_owned(),
                    name: account.name.to_string(),
                    label: account.label.clone(),
                    colour: account.colour,
                    home: home(&self.data_dir, account).to_string_lossy().into_owned(),
                    managed: account.home.is_none(),
                    signed_in: signed_in(&self.data_dir, account),
                    apart: apart.into(),
                    default_in,
                    refused_in,
                });
            }
        }
        let agents = silt_agents::AGENTS
            .into_iter()
            .filter(|agent| !agent.account_env(Path::new("")).is_empty())
            .map(|agent| (agent_key(agent.id()).to_string(), agent.display_name().to_owned()))
            .collect();
        crate::protocol::AccountsView { accounts: views, agents, error }
    }

    /// Replaces the accounts, checked first, and shares their homes with the
    /// adapters. A workspace default naming an account that's gone is
    /// dropped, and the agent picks again there.
    pub(crate) fn set_accounts(&mut self, accounts: Accounts) -> Result<(), CoreError> {
        for account in &accounts.accounts {
            let agent = adapter(&account.agent).filter(|agent| !agent.account_env(Path::new("")).is_empty());
            if agent.is_none() {
                return Err(CoreError::Invalid(format!("{} can't run in an account's home", account.agent)));
            }
            if account.label.trim().is_empty() {
                return Err(CoreError::Invalid(format!("give {} a label", account.key())));
            }
        }
        save(&self.data_dir, &accounts)?;
        if let Some(mut workspaces) = self.workspaces.clone() {
            let mut dropped = false;
            for workspace in &mut workspaces.workspaces {
                workspace.defaults.accounts.retain(|key, name| {
                    let kept = accounts.get(key, name).is_some();
                    dropped |= !kept;
                    kept
                });
            }
            if dropped {
                crate::workspaces::save(&self.data_dir, &workspaces)?;
                self.workspaces = Some(workspaces);
            }
        }
        self.store.records_changed();
        self.share_workspace_homes();
        self.announce(crate::protocol::BusEvent::Threads);
        Ok(())
    }

    /// Makes each agent home a workspace's variables set an account, once,
    /// when the daemon starts (ADR 0230).
    pub(crate) fn adopt_workspace_homes(&mut self) {
        let Some(mut workspaces) = self.workspaces.clone() else {
            return;
        };
        let Ok(mut accounts) = load(&self.data_dir) else {
            return;
        };
        let variables = home_variables();
        let adopted = silt_workspace::adopt_homes(&mut workspaces, &mut accounts, |variable| {
            variables.iter().find(|(name, _)| *name == variable).map(|(_, key)| key.clone())
        });
        if adopted.is_empty() {
            return;
        }
        if let Err(error) = save(&self.data_dir, &accounts).and_then(|()| crate::workspaces::save(&self.data_dir, &workspaces)) {
            tracing::warn!(%error, "couldn't make the workspaces' agent homes accounts");
            return;
        }
        for adopted in &adopted {
            tracing::info!(workspace = %adopted.workspace, variable = %adopted.variable, account = %adopted.account, "a workspace's agent home is now an account");
        }
        self.workspaces = Some(workspaces);
        self.store.records_changed();
    }

    /// The account `thread`'s latest session ran on, where it was another
    /// than its agent's `default`, so a resume goes on on it.
    pub(crate) fn thread_account(&self, thread: silt_types::ThreadId) -> Option<AccountName> {
        let session = self.sessions.iter().rev().find(|session| session.record.thread == thread)?;
        let family = self.families().get(&session.family)?;
        AccountName::new(family.session_account(&session.reference())).ok().filter(|name| !name.is_default())
    }

    /// The variables putting the agent `agent_id` (a registry or adapter
    /// id) in `account`'s home.
    pub(crate) fn account_env(&self, agent_id: &str, account: &AccountName) -> Result<Vec<(String, String)>, CoreError> {
        let accounts = if account.is_default() { Accounts::default() } else { self.accounts()? };
        env_for(&self.data_dir, &accounts, &agent_key(agent_id), account)
    }

    /// Whether Silt's session `id` of `thread`'s web UI agent ran on
    /// `account`.
    pub(crate) fn session_ran_on(&self, thread: silt_types::ThreadId, id: &str, account: &AccountName) -> bool {
        let Some(family) = self.threads.get(&thread).and_then(|record| self.families().get(&record.family)) else {
            return account.is_default();
        };
        let session = silt_log::SessionRef { agent: silt_agents::acp::AGENT.to_owned(), id: id.to_owned() };
        family.session_account(&session) == account.as_str()
    }

    /// The home of the account whose plan usage to read for `agent`: the
    /// one named, else `thread`'s; none for a `default`, whose home the
    /// workspace's folder decides.
    pub(crate) fn usage_account_home(
        &self,
        agent: &str,
        thread: Option<silt_types::ThreadId>,
        named: Option<&str>,
    ) -> Result<Option<PathBuf>, CoreError> {
        let account = match self::named(named)? {
            Some(name) => Some(name),
            None => thread
                .and_then(|thread| self.acp.get(&thread).map(|run| run.account.clone()).or_else(|| self.thread_account(thread))),
        };
        let Some(name) = account.filter(|name| !name.is_default()) else {
            return Ok(None);
        };
        let key = agent_key(agent).agent();
        let accounts = self.accounts()?;
        let found = accounts.get(&key, &name).ok_or_else(|| CoreError::Invalid(format!("there's no account {key}:{name}")))?;
        Ok(Some(home(&self.data_dir, found)))
    }

    /// Records the account a session runs on, once (ADR 0230).
    pub(crate) async fn note_session_account(&mut self, session_id: &str, account: &str) -> Result<(), CoreError> {
        let Ok(name) = AccountName::new(account) else {
            return Ok(());
        };
        let Some(session) = self.session(session_id) else {
            return Ok(());
        };
        let reference = session.reference();
        let (family, thread) = (session.family, session.record.thread);
        let recorded = self.families().get(&family).map(|loaded| loaded.session_account(&reference).to_owned());
        if recorded.as_deref() == Some(name.as_str()) || (name.is_default() && recorded.is_none()) {
            return Ok(());
        }
        let op = silt_log::ConvOp::SessionAccount { session: reference.clone(), account: name.to_string() };
        self.append_conv(family, thread, crate::sessions::agent_author(&reference), op).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acme(agent: &str) -> Account {
        Account {
            agent: AgentKey::new(agent),
            name: AccountName::new("acme").expect("a name"),
            label: "Acme".into(),
            colour: None,
            home: None,
            credential: None,
        }
    }

    #[test]
    fn an_account_runs_in_its_own_home_and_default_where_it_always_did() {
        let data = tempfile::tempdir().expect("temp dir");
        let accounts = Accounts { accounts: vec![acme("agy"), acme("opencode")] };
        let name = AccountName::new("acme").expect("a name");
        let env = env_for(data.path(), &accounts, &AgentKey::new("agy"), &name).expect("its variables");
        let home = data.path().join("accounts/agy/acme");
        assert_eq!(
            env,
            vec![
                (silt_agents::antigravity::HOME_VARIABLE.to_owned(), home.to_string_lossy().into_owned()),
                (ACCOUNT_VARIABLE.to_owned(), "acme".to_owned())
            ]
        );
        assert!(home.is_dir(), "its home is made");
        let default = env_for(data.path(), &accounts, &AgentKey::new("agy"), &AccountName::default_account()).expect("none");
        assert_eq!(default, vec![(ACCOUNT_VARIABLE.to_owned(), "default".to_owned())]);
        assert!(env_for(data.path(), &accounts, &AgentKey::new("opencode"), &name).is_err(), "no home variable");
    }

    #[test]
    fn a_missing_file_is_no_accounts_and_a_broken_one_an_error() {
        let data = tempfile::tempdir().expect("temp dir");
        assert_eq!(load(data.path()), Ok(Accounts::default()));
        std::fs::write(data.path().join(FILE), r#"{"accounts":[{"agent":"agy","name":"Acme Corp","label":"x"}]}"#)
            .expect("written");
        assert!(load(data.path()).expect_err("refused").contains("Acme Corp"));
        let accounts = Accounts { accounts: vec![acme("agy")] };
        save(data.path(), &accounts).expect("saved");
        assert_eq!(load(data.path()), Ok(accounts));
    }

    #[test]
    fn every_home_variable_names_its_agent() {
        let variables = home_variables();
        assert!(variables.contains(&("CLAUDE_CONFIG_DIR", AgentKey::new("claude"))));
        assert!(variables.contains(&(silt_agents::antigravity::HOME_VARIABLE, AgentKey::new("agy"))));
        assert!(!variables.iter().any(|(_, key)| key.as_str() == "opencode"));
    }
}

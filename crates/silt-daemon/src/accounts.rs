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

/// The variables that put the agent `key` on account `name`, its home made
/// first: its home's variables, and its key in the agent's own variable for
/// one that signs in with a key. None for its `default`, whose home is
/// wherever the process's variables point it. Every run is told its account,
/// for its hooks.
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
    let agent = adapter(key).ok_or_else(|| CoreError::Invalid(format!("no agent {key}")))?;
    let variables = agent.account_env(&home(data_dir, account));
    if variables.is_empty() && account.api_key.is_none() {
        return Err(CoreError::Invalid(format!("{key} can't run in an account's home; its accounts sign in with a key")));
    }
    if account.home.is_none() && !variables.is_empty() {
        std::fs::create_dir_all(home(data_dir, account))?;
    }
    let mut env: Vec<(String, String)> = variables
        .into_iter()
        .map(|(variable, folder)| (variable.to_owned(), folder.to_string_lossy().into_owned()))
        .chain(agent.account_extra_env().iter().map(|(variable, value)| ((*variable).to_owned(), (*value).to_owned())))
        .collect();
    if let Some(api_key) = &account.api_key {
        let variable = api_key
            .variable()
            .or_else(|| agent.model_apis().first().map(|api| api.variable))
            .ok_or_else(|| CoreError::Invalid(format!("{key} reads no API key")))?;
        env.push((variable.to_owned(), key_of(account, api_key)?));
    }
    env.push(told);
    Ok(env)
}

/// Whether an agent's accounts can run in a home of their own, else only
/// sign in with a key.
pub fn takes_home(agent: &dyn Agent) -> bool {
    !agent.account_env(Path::new("")).is_empty()
}

/// Whether an agent can have accounts at all: in a home, or with a key.
pub fn takes_accounts(agent: &dyn Agent) -> bool {
    takes_home(agent) || !agent.model_apis().is_empty()
}

/// The keyring name of an account's key.
fn key_name(account: &AgentKey) -> String {
    format!("account:{account}")
}

/// Keeps `secret` in the keyring as the key of the account `account`
/// (`agy:acme`), or forgets it.
pub fn set_key(account: &AgentKey, secret: Option<&str>) -> Result<(), CoreError> {
    silt_os::set_secret(&key_name(account), secret)
        .map_err(|error| CoreError::Invalid(format!("the keyring refused it: {error}")))
}

/// An account's key, read now: from the keyring, or what its command prints,
/// run as the person outside every sandbox.
fn key_of(account: &Account, api_key: &silt_workspace::ApiKey) -> Result<String, CoreError> {
    let missing =
        || CoreError::Invalid(format!("{}'s key isn't here; `silt account key {}` sets it", account.key(), account.key()));
    match api_key {
        silt_workspace::ApiKey::Keyring { .. } => silt_os::secret(&key_name(&account.key()))
            .map_err(CoreError::Invalid)?
            .filter(|key| !key.is_empty())
            .ok_or_else(missing),
        silt_workspace::ApiKey::Command { command, .. } => {
            let argv: Vec<&str> = command.split_whitespace().collect();
            let (program, args) = argv.split_first().ok_or_else(missing)?;
            let output =
                std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output().map_err(|error| {
                    CoreError::Invalid(format!("couldn't run {program} for {}'s key: {error}", account.key()))
                })?;
            let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !output.status.success() || printed.is_empty() {
                return Err(CoreError::Invalid(format!("`{command}` printed no key for {}", account.key())));
            }
            Ok(printed)
        }
    }
}

/// Whether an agent is signed in, from the files its sign-in is kept in:
/// unknown where it keeps none Silt can see, and, for an agent that may keep
/// it in the OS keyring instead, where no file is there.
fn signed_in_by(agent: &dyn Agent, files: &[PathBuf]) -> Option<bool> {
    if files.is_empty() {
        return None;
    }
    if files.iter().any(|file| file.exists()) {
        return Some(true);
    }
    (agent.sign_in_apart() != silt_agents::SignInApart::Unchecked).then_some(false)
}

/// The variables an account's home is given in, as a lookup.
fn account_lookup(agent: &dyn Agent, home: &Path) -> impl Fn(&str) -> Option<String> {
    let variables: Vec<(&str, PathBuf)> = agent.account_env(home);
    move |name: &str| {
        variables.iter().find(|(variable, _)| *variable == name).map(|(_, folder)| folder.to_string_lossy().into_owned())
    }
}

/// Whether `account` is signed in here, where Silt can tell. An agent told
/// to keep an account's sign-in in its home keeps it nowhere else.
pub fn signed_in(data_dir: &Path, account: &Account) -> Option<bool> {
    if account.api_key.is_some() {
        return Some(true);
    }
    let agent = adapter(&account.agent)?;
    let user_home = silt_os::home_dir()?;
    let account_home = home(data_dir, account);
    let lookup = account_lookup(agent, &account_home);
    if let Some(signed_in) = agent.signed_in_at(&user_home, &lookup) {
        return Some(signed_in);
    }
    let files = agent.sign_in_kept(&user_home, &lookup);
    if !agent.account_extra_env().is_empty() && !files.is_empty() {
        return Some(files.iter().any(|file| file.exists()));
    }
    signed_in_by(agent, &files)
}

/// Whether `account`'s sign-in is kept apart from its agent's others here
/// (ADR 0230): an agent that may keep a `default`'s in the OS keyring keeps
/// another account's in its home, as it's told to.
pub fn kept_apart(data_dir: &Path, account: &Account) -> silt_agents::SignInApart {
    let Some(agent) = adapter(&account.agent) else { return silt_agents::SignInApart::No };
    match agent.sign_in_apart() {
        silt_agents::SignInApart::Unchecked if !agent.account_extra_env().is_empty() => silt_agents::SignInApart::Yes,
        silt_agents::SignInApart::Unchecked if signed_in(data_dir, account) == Some(true) => silt_agents::SignInApart::Yes,
        apart => apart,
    }
}

/// Refuses to start an account that isn't signed in when its agent would
/// run it on another's sign-in instead, as Copilot runs on the person's own
/// from the keyring.
pub fn check_signed_in(data_dir: &Path, accounts: &Accounts, key: &AgentKey, name: &AccountName) -> Result<(), CoreError> {
    if name.is_default() {
        return Ok(());
    }
    let Some(account) = accounts.get(&key.agent(), name) else { return Ok(()) };
    let borrows = adapter(key).is_some_and(|agent| agent.borrows_sign_in());
    if borrows && account.api_key.is_none() && signed_in(data_dir, account) == Some(false) {
        let key = account.key();
        return Err(CoreError::Invalid(format!(
            "{key} isn't signed in, and would run on your own sign-in instead; sign it in first, from Settings › Agent accounts or `silt account sign-in {key}`"
        )));
    }
    Ok(())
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
        let mut only_default = Vec::new();
        for agent in silt_agents::AGENTS {
            let key = agent_key(agent.id());
            if !takes_accounts(agent) {
                continue;
            }
            let own: Vec<&Account> = accounts.of(&key).collect();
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
            let apart = |apart: silt_agents::SignInApart| match apart {
                silt_agents::SignInApart::Yes => "yes",
                silt_agents::SignInApart::Unchecked => "unchecked",
                silt_agents::SignInApart::No => "no",
            };
            let default = AccountName::default_account();
            let default_home = agent.homes(&user_home, &|name| std::env::var(name).ok()).into_iter().next().unwrap_or_default();
            let default_files = agent.sign_in_kept(&user_home, &|name| std::env::var(name).ok());
            let (default_in, refused_in) = used(&default);
            let default_view = crate::protocol::AccountView {
                agent: key.to_string(),
                agent_name: agent.display_name().to_owned(),
                name: default.to_string(),
                label: "Your own".into(),
                colour: None,
                home: default_home.to_string_lossy().into_owned(),
                managed: false,
                signed_in: signed_in_by(agent, &default_files),
                apart: apart(agent.sign_in_apart()).into(),
                default_in,
                refused_in,
                api_key: None,
                sign_in: self.account_sign_in_view(&AgentKey::for_account(&key, &default)),
                stored: None,
            };
            if own.is_empty() {
                only_default.push(default_view);
                continue;
            }
            views.push(default_view);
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
                    apart: apart(kept_apart(&self.data_dir, account)).into(),
                    default_in,
                    refused_in,
                    api_key: account.api_key.as_ref().map(|api_key| match api_key {
                        silt_workspace::ApiKey::Keyring { .. } => "keyring".to_owned(),
                        silt_workspace::ApiKey::Command { .. } => "command".to_owned(),
                    }),
                    sign_in: self.account_sign_in_view(&account.key()),
                    stored: Some(account.clone()),
                });
            }
        }
        let agents = silt_agents::AGENTS
            .into_iter()
            .filter(|agent| takes_accounts(*agent))
            .map(|agent| (agent_key(agent.id()).to_string(), agent.display_name().to_owned()))
            .collect();
        let key_only = silt_agents::AGENTS
            .into_iter()
            .filter(|agent| takes_accounts(*agent) && !takes_home(*agent))
            .map(|agent| agent_key(agent.id()).to_string())
            .collect();
        crate::protocol::AccountsView { accounts: views, only_default, agents, key_only, error }
    }

    /// Replaces the accounts, checked first, and shares their homes with the
    /// adapters. A workspace default naming an account that's gone is
    /// dropped, and the agent picks again there.
    pub(crate) fn set_accounts(&mut self, accounts: Accounts) -> Result<(), CoreError> {
        for account in &accounts.accounts {
            let agent = adapter(&account.agent).filter(|agent| takes_accounts(*agent));
            let Some(agent) = agent else {
                return Err(CoreError::Invalid(format!("{} can't have accounts", account.agent)));
            };
            if !takes_home(agent) && account.api_key.is_none() {
                return Err(CoreError::Invalid(format!("{} can't run in an account's home; give it a key", account.key())));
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
            api_key: None,
        }
    }

    #[test]
    fn an_account_runs_in_its_own_home_and_default_where_it_always_did() {
        let data = tempfile::tempdir().expect("temp dir");
        let accounts = Accounts { accounts: vec![acme("agy"), acme("opencode")] };
        let name = AccountName::new("acme").expect("a name");
        let env = env_for(data.path(), &accounts, &AgentKey::new("agy"), &name).expect("its variables");
        let home = data.path().join("accounts").join("agy").join("acme");
        assert_eq!(
            env,
            vec![
                (silt_agents::antigravity::HOME_VARIABLE.to_owned(), home.to_string_lossy().into_owned()),
                (silt_agents::antigravity::FILE_SIGN_IN.to_owned(), "1".to_owned()),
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

    #[cfg(unix)]
    #[test]
    fn an_account_with_a_key_gets_it_in_its_agents_variable_and_opencode_may_have_one() {
        let data = tempfile::tempdir().expect("temp dir");
        let mut gemini = acme("agy");
        gemini.api_key = Some(silt_workspace::ApiKey::Command { command: "echo sk-acme".into(), variable: None });
        let mut opencode = acme("opencode");
        opencode.api_key =
            Some(silt_workspace::ApiKey::Command { command: "echo sk-open".into(), variable: Some("OPENROUTER_API_KEY".into()) });
        let accounts = Accounts { accounts: vec![gemini, opencode] };
        let name = AccountName::new("acme").expect("a name");
        let env = env_for(data.path(), &accounts, &AgentKey::new("agy"), &name).expect("its variables");
        assert!(env.contains(&("GEMINI_API_KEY".to_owned(), "sk-acme".to_owned())), "{env:?}");
        let env = env_for(data.path(), &accounts, &AgentKey::new("opencode"), &name).expect("a key alone");
        assert_eq!(
            env,
            vec![("OPENROUTER_API_KEY".to_owned(), "sk-open".to_owned()), (ACCOUNT_VARIABLE.to_owned(), "acme".to_owned())]
        );
        let mut silent = acme("claude");
        silent.api_key = Some(silt_workspace::ApiKey::Command { command: "true".into(), variable: None });
        let accounts = Accounts { accounts: vec![silent] };
        assert!(env_for(data.path(), &accounts, &AgentKey::new("claude"), &name).is_err(), "a command that prints nothing");
    }

    #[test]
    fn an_antigravity_account_keeps_its_sign_in_in_its_own_home() {
        let data = tempfile::tempdir().expect("temp dir");
        let account = acme("agy");
        assert_eq!(kept_apart(data.path(), &account), silt_agents::SignInApart::Yes, "told to keep it in its home");
        assert_eq!(signed_in(data.path(), &account), Some(false), "it keeps it nowhere else");
        let app = home(data.path(), &account).join(".gemini").join("antigravity-cli");
        std::fs::create_dir_all(&app).expect("its folder");
        std::fs::write(app.join("antigravity-oauth-token"), "x").expect("its sign-in");
        assert_eq!(kept_apart(data.path(), &account), silt_agents::SignInApart::Yes);
        assert_eq!(signed_in(data.path(), &account), Some(true));
    }

    #[test]
    fn a_copilot_account_runs_only_once_it_is_signed_in_as_itself() {
        let data = tempfile::tempdir().expect("temp dir");
        let accounts = Accounts { accounts: vec![acme("copilot")] };
        let (copilot, name) = (AgentKey::new("copilot"), AccountName::new("acme").expect("a name"));
        let refused = check_signed_in(data.path(), &accounts, &copilot, &name).expect_err("not signed in");
        assert!(refused.to_string().contains("would run on your own sign-in"), "{refused}");
        assert!(check_signed_in(data.path(), &accounts, &copilot, &AccountName::default_account()).is_ok());
        let home = home(data.path(), &accounts.accounts[0]);
        std::fs::create_dir_all(&home).expect("its home");
        std::fs::write(home.join("config.json"), r#"{"lastLoggedInUser": {"host": "https://github.com", "login": "ada-acme"}}"#)
            .expect("signed in");
        assert!(check_signed_in(data.path(), &accounts, &copilot, &name).is_ok());
        assert_eq!(signed_in(data.path(), &accounts.accounts[0]), Some(true));
        let claude = Accounts { accounts: vec![acme("claude")] };
        assert!(check_signed_in(data.path(), &claude, &AgentKey::new("claude"), &name).is_ok(), "it asks for its own sign-in");
    }

    #[test]
    fn every_home_variable_names_its_agent() {
        let variables = home_variables();
        assert!(variables.contains(&("CLAUDE_CONFIG_DIR", AgentKey::new("claude"))));
        assert!(variables.contains(&(silt_agents::antigravity::HOME_VARIABLE, AgentKey::new("agy"))));
        assert!(!variables.iter().any(|(_, key)| key.as_str() == "opencode"));
    }
}

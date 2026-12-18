//! Agent accounts (ADR 0230): one agent CLI signed in more than once, each
//! sign-in in a home of its own, and which of them a start runs on.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::AgentKey;

/// The account every agent has: its own folder in the person's home, or
/// wherever the process's variables point it.
pub const DEFAULT_ACCOUNT: &str = "default";

const NAME_CHARS: usize = 32;

/// An account's name, the part after the colon in `agy:acme`. It becomes
/// part of a folder name and of arguments, so it's a short lowercase slug.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(type = "string"))]
#[serde(transparent)]
pub struct AccountName(String);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "an account's name is lowercase letters, digits and dashes, at most {NAME_CHARS}, starting with a letter or a digit, not `{0}`"
)]
pub struct BadAccountName(pub String);

impl AccountName {
    pub fn new(name: &str) -> Result<Self, BadAccountName> {
        let valid = !name.is_empty()
            && name.chars().count() <= NAME_CHARS
            && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            && !name.starts_with('-');
        if valid { Ok(Self(name.to_owned())) } else { Err(BadAccountName(name.to_owned())) }
    }

    pub fn default_account() -> Self {
        Self(DEFAULT_ACCOUNT.to_owned())
    }

    pub fn is_default(&self) -> bool {
        self.0 == DEFAULT_ACCOUNT
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for AccountName {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::new(&name).map_err(serde::de::Error::custom)
    }
}

impl FromStr for AccountName {
    type Err = BadAccountName;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::new(name)
    }
}

impl fmt::Display for AccountName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The colour an account's icon is tinted with wherever it shows. A
/// `default` account keeps the plain icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Colour {
    Slate,
    Olive,
    Rust,
    Honey,
}

impl FromStr for Colour {
    type Err = String;

    fn from_str(colour: &str) -> Result<Self, Self::Err> {
        match colour {
            "slate" => Ok(Self::Slate),
            "olive" => Ok(Self::Olive),
            "rust" => Ok(Self::Rust),
            "honey" => Ok(Self::Honey),
            other => Err(format!("no colour `{other}`: slate, olive, rust or honey")),
        }
    }
}

/// One sign-in of an agent, as `accounts.json` keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Account {
    pub agent: AgentKey,
    pub name: AccountName,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colour: Option<Colour>,
    /// A folder the person named; Silt keeps one under its data when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub home: Option<PathBuf>,
    /// Its model API key, when it signs in with one rather than in its home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<ApiKey>,
}

/// Where an account's model API key is (ADR 0230); the run gets it in the
/// agent's own variable, `variable` or the first its agent reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum ApiKey {
    /// In the OS keyring, under the account's name.
    Keyring {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variable: Option<String>,
    },
    /// What a command prints, run on this machine outside every sandbox,
    /// such as `op read op://work/gemini/key`.
    Command {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        variable: Option<String>,
    },
}

impl ApiKey {
    pub fn variable(&self) -> Option<&str> {
        match self {
            Self::Keyring { variable } | Self::Command { variable, .. } => variable.as_deref(),
        }
    }
}

impl Account {
    /// How rules name it: `agy:acme`.
    pub fn key(&self) -> AgentKey {
        AgentKey::for_account(&self.agent, &self.name)
    }

    /// Its home: the folder named, else `managed` (Silt's folder for it).
    pub fn home_or(&self, managed: PathBuf) -> PathBuf {
        self.home.clone().unwrap_or(managed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountsError {
    #[error("there's already an account {0}")]
    Duplicate(AgentKey),
    #[error("`default` is each agent's own account; give another name")]
    Reserved,
    #[error("there's no account {0}")]
    Missing(AgentKey),
}

/// The accounts of this machine, besides each agent's `default`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Accounts {
    #[serde(default)]
    pub accounts: Vec<Account>,
}

/// What a start asked for, to pick the account it runs on.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pick<'a> {
    /// The account it named, such as `--account acme`.
    pub named: Option<&'a AccountName>,
    /// The account of the thread that asks, for an ask or a judge.
    pub caller: Option<&'a AccountName>,
    /// The workspace's default account for the agent.
    pub workspace_default: Option<&'a AccountName>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PickRefusal {
    #[error("there's no account {agent}:{name} on this machine; `silt account add {agent}:{name}` adds it")]
    Unknown { agent: AgentKey, name: AccountName },
    #[error("this workspace's rules don't allow {agent}:{name}")]
    NotAllowed { agent: AgentKey, name: AccountName },
    #[error("this workspace's rules allow none of {agent}'s accounts on this machine")]
    NoneAllowed { agent: AgentKey },
    #[error("{agent} has several accounts this workspace allows; name one: {}", names.join(", "))]
    Choose { agent: AgentKey, names: Vec<String> },
}

impl Accounts {
    pub fn get(&self, agent: &AgentKey, name: &AccountName) -> Option<&Account> {
        self.accounts.iter().find(|account| account.agent == *agent && account.name == *name)
    }

    pub fn of<'a>(&'a self, agent: &'a AgentKey) -> impl Iterator<Item = &'a Account> {
        self.accounts.iter().filter(move |account| account.agent == *agent)
    }

    /// The names an agent's accounts go by here, its `default` first.
    pub fn names_of(&self, agent: &AgentKey) -> Vec<AccountName> {
        std::iter::once(AccountName::default_account()).chain(self.of(agent).map(|account| account.name.clone())).collect()
    }

    /// Whether any agent has more than its `default`.
    pub fn has_several(&self, agent: &AgentKey) -> bool {
        self.of(agent).next().is_some()
    }

    /// The colour a new account named `name` starts with: that of the
    /// person's other accounts of that name, so all of `acme` match.
    pub fn colour_for(&self, name: &AccountName) -> Option<Colour> {
        self.accounts.iter().find(|account| account.name == *name).and_then(|account| account.colour)
    }

    pub fn add(&mut self, account: Account) -> Result<(), AccountsError> {
        if account.name.is_default() {
            return Err(AccountsError::Reserved);
        }
        if self.get(&account.agent, &account.name).is_some() {
            return Err(AccountsError::Duplicate(account.key()));
        }
        self.accounts.push(account);
        Ok(())
    }

    pub fn remove(&mut self, agent: &AgentKey, name: &AccountName) -> Result<Account, AccountsError> {
        let at = self
            .accounts
            .iter()
            .position(|account| account.agent == *agent && account.name == *name)
            .ok_or_else(|| AccountsError::Missing(AgentKey::for_account(agent, name)))?;
        Ok(self.accounts.remove(at))
    }

    /// What a file read from disk may hold: no account twice, none named
    /// `default`.
    pub fn check(&self) -> Result<(), AccountsError> {
        let mut seen = BTreeSet::new();
        for account in &self.accounts {
            if account.name.is_default() {
                return Err(AccountsError::Reserved);
            }
            if !seen.insert(account.key()) {
                return Err(AccountsError::Duplicate(account.key()));
            }
        }
        Ok(())
    }

    /// The account `agent` starts on: the one named; else the one named as
    /// its caller's; else the workspace's default; else the only one the
    /// rules allow; else its `default`, if allowed.
    pub fn pick(
        &self,
        agent: &AgentKey,
        pick: Pick<'_>,
        allowed: impl Fn(&AccountName) -> bool,
    ) -> Result<AccountName, PickRefusal> {
        let names = self.names_of(agent);
        if let Some(named) = pick.named {
            if !names.contains(named) {
                return Err(PickRefusal::Unknown { agent: agent.clone(), name: named.clone() });
            }
            return if allowed(named) {
                Ok(named.clone())
            } else {
                Err(PickRefusal::NotAllowed { agent: agent.clone(), name: named.clone() })
            };
        }
        let usable = |name: &&AccountName| names.contains(name) && allowed(name);
        if let Some(name) = pick.caller.filter(usable).or_else(|| pick.workspace_default.filter(usable)) {
            return Ok(name.clone());
        }
        let permitted: Vec<&AccountName> = names.iter().filter(|name| allowed(name)).collect();
        match permitted.as_slice() {
            [] => Err(PickRefusal::NoneAllowed { agent: agent.clone() }),
            [only] => Ok((*only).clone()),
            several => {
                several.iter().find(|name| name.is_default()).map(|name| (*name).clone()).ok_or_else(|| PickRefusal::Choose {
                    agent: agent.clone(),
                    names: several.iter().map(|name| AgentKey::for_account(agent, name).to_string()).collect(),
                })
            }
        }
    }
}

/// Whether a rule's list lets `agent` run on `account`: it names the agent
/// alone, which allows every account, or that account. With no account,
/// whether it allows any of the agent's.
pub fn list_allows(list: &BTreeSet<AgentKey>, agent: &AgentKey, account: Option<&AccountName>) -> bool {
    list.contains(agent)
        || match account {
            Some(account) => list.contains(&AgentKey::for_account(agent, account)),
            None => list.iter().any(|entry| entry.agent() == *agent),
        }
}

/// Two rules' lists at once: what both allow. `agy` and `agy:acme` give
/// `agy:acme`.
pub fn both_lists(mine: &BTreeSet<AgentKey>, theirs: &BTreeSet<AgentKey>) -> BTreeSet<AgentKey> {
    let within = |entry: &&AgentKey, list: &BTreeSet<AgentKey>| {
        list.contains(entry) || (entry.account().is_some() && list.contains(&entry.agent()))
    };
    mine.iter().filter(|entry| within(entry, theirs)).chain(theirs.iter().filter(|entry| within(entry, mine))).cloned().collect()
}

/// The account a workspace's own home for an agent became.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adopted {
    pub workspace: String,
    pub variable: String,
    pub account: AgentKey,
}

/// Makes each agent home a workspace's variables set (`CLAUDE_CONFIG_DIR`
/// and the like, ADR 0065) an account in the same folder, the workspace's
/// default for its agent, and takes the variable out of its `env`.
/// `agent_of` names the agent a variable is the home of. A folder another
/// workspace already made an account of is that account.
pub fn adopt_homes(
    workspaces: &mut crate::Workspaces,
    accounts: &mut Accounts,
    agent_of: impl Fn(&str) -> Option<AgentKey>,
) -> Vec<Adopted> {
    let mut adopted = Vec::new();
    for workspace in &mut workspaces.workspaces {
        let homes: Vec<(String, AgentKey, PathBuf)> = workspace
            .env
            .iter()
            .filter_map(|(variable, value)| Some((variable.clone(), agent_of(variable)?, PathBuf::from(value))))
            .filter(|(_, _, home)| home.is_absolute())
            .collect();
        for (variable, agent, home) in homes {
            let existing = accounts.of(&agent).find(|account| account.home.as_ref() == Some(&home)).map(|a| a.name.clone());
            let name = existing.unwrap_or_else(|| {
                let name = free_name(accounts, &agent, &slug(workspace.id.as_str()));
                accounts.accounts.push(Account {
                    agent: agent.clone(),
                    name: name.clone(),
                    label: workspace.name.clone(),
                    colour: accounts.colour_for(&name),
                    home: Some(home.clone()),
                    api_key: None,
                });
                name
            });
            workspace.env.remove(&variable);
            workspace.defaults.accounts.entry(agent.clone()).or_insert_with(|| name.clone());
            adopted.push(Adopted { workspace: workspace.name.clone(), variable, account: AgentKey::for_account(&agent, &name) });
        }
    }
    adopted
}

/// A workspace id as an account name: lowercase, dashes for the rest.
fn slug(id: &str) -> String {
    let mut slug: String =
        id.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).take(NAME_CHARS).collect();
    while slug.starts_with('-') {
        slug.remove(0);
    }
    if slug.is_empty() || slug == DEFAULT_ACCOUNT { "workspace".to_owned() } else { slug }
}

/// `wanted`, or `wanted-2` and on where the agent already has one by that
/// name.
fn free_name(accounts: &Accounts, agent: &AgentKey, wanted: &str) -> AccountName {
    let taken = |name: &AccountName| accounts.get(agent, name).is_some();
    (1..)
        .map(|n| if n == 1 { wanted.to_owned() } else { format!("{}-{n}", &wanted[..wanted.len().min(NAME_CHARS - 4)]) })
        .filter_map(|candidate| AccountName::new(&candidate).ok())
        .find(|name| !taken(name))
        .expect("some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspaces_agent_home_becomes_its_default_account_in_the_same_folder() {
        let home = std::env::temp_dir().join("work-claude");
        let mut workspaces: crate::Workspaces = serde_json::from_value(serde_json::json!({
            "default": "personal",
            "workspaces": [
                {"id": "personal", "name": "Personal"},
                {"id": "acme", "name": "Acme", "env": {"CLAUDE_CONFIG_DIR": home, "AWS_PROFILE": "acme"}},
                {"id": "acme-2", "name": "Acme labs", "env": {"CLAUDE_CONFIG_DIR": home}}
            ]
        }))
        .expect("workspaces");
        let mut accounts = Accounts::default();
        let adopted = adopt_homes(&mut workspaces, &mut accounts, |variable| {
            (variable == "CLAUDE_CONFIG_DIR").then(|| AgentKey::new("claude"))
        });
        assert_eq!(adopted.iter().map(|a| a.account.to_string()).collect::<Vec<_>>(), ["claude:acme", "claude:acme"]);
        assert_eq!(accounts.accounts.len(), 1, "one folder, one account");
        let acme = &accounts.accounts[0];
        assert_eq!((acme.label.as_str(), acme.home.as_deref()), ("Acme", Some(home.as_path())));
        for workspace in workspaces.workspaces.iter().filter(|workspace| workspace.id.as_str() != "personal") {
            assert!(!workspace.env.contains_key("CLAUDE_CONFIG_DIR"));
            assert_eq!(workspace.defaults.accounts.get(&AgentKey::new("claude")), Some(&name("acme")));
        }
        assert_eq!(workspaces.workspaces[1].env.get("AWS_PROFILE").map(String::as_str), Some("acme"), "other variables stay");
        assert!(adopt_homes(&mut workspaces, &mut accounts, |_| Some(AgentKey::new("claude"))).is_empty(), "once");
    }

    #[test]
    fn an_adopted_name_avoids_one_the_agent_has() {
        let accounts = with(&[account("claude", "acme")]);
        assert_eq!(free_name(&accounts, &AgentKey::new("claude"), "acme"), name("acme-2"));
        assert_eq!(slug("Default"), "workspace");
        assert_eq!(slug("My Work!"), "my-work-");
    }

    fn name(name: &str) -> AccountName {
        AccountName::new(name).expect("a valid name")
    }

    fn agy() -> AgentKey {
        AgentKey::new("agy")
    }

    fn account(agent: &str, account: &str) -> Account {
        Account {
            agent: AgentKey::new(agent),
            name: name(account),
            label: account.to_owned(),
            colour: None,
            home: None,
            api_key: None,
        }
    }

    fn keys(keys: &[&str]) -> BTreeSet<AgentKey> {
        keys.iter().map(|key| AgentKey::new(*key)).collect()
    }

    fn with(list: &[Account]) -> Accounts {
        Accounts { accounts: list.to_vec() }
    }

    #[test]
    fn a_name_is_a_short_lowercase_slug() {
        for good in ["acme", "acme-2", "0x"] {
            assert!(AccountName::new(good).is_ok(), "{good}");
        }
        for bad in ["", "Acme", "acme corp", "-acme", "../x", "a/b", &"a".repeat(33)] {
            assert!(AccountName::new(bad).is_err(), "{bad}");
        }
        assert!(serde_json::from_str::<AccountName>("\"Acme Corp\"").is_err());
    }

    #[test]
    fn default_is_each_agents_own_and_cant_be_added() {
        let mut accounts = Accounts::default();
        assert_eq!(accounts.add(account("agy", "default")), Err(AccountsError::Reserved));
        accounts.add(account("agy", "acme")).expect("added");
        assert_eq!(accounts.add(account("agy", "acme")), Err(AccountsError::Duplicate(AgentKey::new("agy:acme"))));
        accounts.add(account("claude", "acme")).expect("another agent's acme");
        assert_eq!(accounts.names_of(&agy()), vec![name("default"), name("acme")]);
    }

    #[test]
    fn a_new_account_takes_the_colour_of_others_with_its_name() {
        let mut acme = account("claude", "acme");
        acme.colour = Some(Colour::Slate);
        let accounts = with(&[acme]);
        assert_eq!(accounts.colour_for(&name("acme")), Some(Colour::Slate));
        assert_eq!(accounts.colour_for(&name("other")), None);
    }

    #[test]
    fn a_named_account_runs_if_it_exists_and_is_allowed() {
        let accounts = with(&[account("agy", "acme")]);
        let acme = name("acme");
        let pick = Pick { named: Some(&acme), ..Pick::default() };
        assert_eq!(accounts.pick(&agy(), pick, |_| true), Ok(acme.clone()));
        assert_eq!(
            accounts.pick(&agy(), pick, |name| name.is_default()),
            Err(PickRefusal::NotAllowed { agent: agy(), name: acme.clone() })
        );
        let other = name("other");
        assert!(matches!(
            accounts.pick(&agy(), Pick { named: Some(&other), ..Pick::default() }, |_| true),
            Err(PickRefusal::Unknown { .. })
        ));
    }

    #[test]
    fn the_callers_account_name_comes_before_the_workspace_default() {
        let accounts = with(&[account("agy", "acme"), account("agy", "side")]);
        let (acme, side) = (name("acme"), name("side"));
        let pick = Pick { named: None, caller: Some(&acme), workspace_default: Some(&side) };
        assert_eq!(accounts.pick(&agy(), pick, |_| true), Ok(acme.clone()));
        let refused_caller = accounts.pick(&agy(), pick, |name| *name != acme);
        assert_eq!(refused_caller, Ok(side.clone()), "a caller's account the rules refuse is passed over");
        let missing = name("elsewhere");
        let pick = Pick { named: None, caller: Some(&missing), workspace_default: None };
        assert_eq!(accounts.pick(&agy(), pick, |_| true), Ok(name("default")));
    }

    #[test]
    fn with_nothing_named_the_only_allowed_account_runs_else_default() {
        let accounts = with(&[account("agy", "acme"), account("agy", "side")]);
        assert_eq!(accounts.pick(&agy(), Pick::default(), |name| name.as_str() == "acme"), Ok(name("acme")));
        assert_eq!(accounts.pick(&agy(), Pick::default(), |_| true), Ok(name("default")));
        assert_eq!(
            accounts.pick(&agy(), Pick::default(), |name| !name.is_default()),
            Err(PickRefusal::Choose { agent: agy(), names: vec!["agy:acme".into(), "agy:side".into()] })
        );
        assert_eq!(accounts.pick(&agy(), Pick::default(), |_| false), Err(PickRefusal::NoneAllowed { agent: agy() }));
    }

    #[test]
    fn an_agent_alone_allows_every_account_and_an_account_only_itself() {
        let list = keys(&["claude", "agy:acme"]);
        assert!(list_allows(&list, &AgentKey::new("claude"), Some(&name("acme"))));
        assert!(list_allows(&list, &AgentKey::new("claude"), Some(&name("default"))));
        assert!(list_allows(&list, &agy(), Some(&name("acme"))));
        assert!(!list_allows(&list, &agy(), Some(&name("default"))));
        assert!(list_allows(&list, &agy(), None), "some account of agy is allowed");
        assert!(!list_allows(&list, &AgentKey::new("codex"), None));
    }

    #[test]
    fn both_lists_keep_the_narrower_entry() {
        assert_eq!(both_lists(&keys(&["agy", "claude"]), &keys(&["agy:acme", "claude"])), keys(&["agy:acme", "claude"]));
        assert_eq!(both_lists(&keys(&["agy:acme"]), &keys(&["agy:side"])), keys(&[]));
        assert_eq!(both_lists(&keys(&["agy:acme", "codex"]), &keys(&["agy"])), keys(&["agy:acme"]));
    }
}

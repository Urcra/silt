//! Workspaces (ADR 0065): which projects belong to one, the server their
//! threads sync with, and the rules for agents started in it. Pure: the
//! daemon and the CLI read the files and enforce what this decides.

mod accounts;
mod asks;
mod cloud;
mod computer;
mod desktop;
mod dictation;
mod folders;
mod judge;
mod plugins;
mod policy;
mod ports;
mod preset;
mod reach;
mod record_limit;
mod research;
mod sandbox;
mod seatbelt;
mod workspace;

pub use accounts::{
    Account, AccountName, Accounts, AccountsError, Adopted, ApiKey, BadAccountName, Colour, DEFAULT_ACCOUNT, Pick, PickRefusal,
    adopt_homes, both_lists, list_allows,
};
pub use asks::{ASKS_AT_ONCE, AskPolicy, AskRefusal};
pub use cloud::{CLOUD_AT_ONCE, CLOUD_PER_HOUR, CloudCaller, CloudPolicy, CloudRefusal, Vendor};
pub use computer::{Computer, ComputerProfile, ComputerRules, Desktop, RunComputer};
pub use desktop::{A11Y_BUS, DESKTOP_BUSES, DesktopPaths, SESSION_BUS, X11_SOCKETS, desktop_plan};
pub use dictation::{DictationEngine, UnknownEngine, WorkspaceDictation};
pub use folders::{FolderAnswer, FolderRule, FolderVerdict};
pub use judge::Judge;
pub use plugins::{OrgPlugin, OrgPluginRule, PluginPolicy};
pub use policy::{
    AgentChoice, AgentKey, Broken, KNOWN_AGENTS, ModeMeaning, OrgPolicy, Policy, Refusal, Rules, SandboxSupport, Source,
    agent_key, check_move,
};
pub use ports::{LOCAL_SERVERS, PortRule};
pub use preset::Preset;
pub use reach::{Backend, Devices, Extra, Network, Reach, SandboxChoice};
pub use record_limit::{
    BadRecordLimit, MAX_RECORD_LIMIT_MIB, ProjectSettings, ProjectsSettings, RecordLimit, check_record_limit, record_limit,
};
pub use research::{RESEARCH_MAX_PARALLEL, ResearchDefaults, ResearchPolicy};
pub use sandbox::{
    ALWAYS_BLOCKED, Cidr, ExtraDir, ExtraRepo, HandedFile, Mount, MountKind, PathDir, Relay, RunPaths, SandboxPlan,
    TAILSCALE_RANGES, expand_home, handed_at, handed_refusal, parse_range, plan, subtract,
};
pub use seatbelt::{SeatbeltPaths, profile as seatbelt_profile};
pub use workspace::{
    AgentDefaults, BadClaim, BadWorkspaceId, Defaults, InvalidWorkspaces, LeftOrg, MatchRule, OrgPart, Resolved, ServerBinding,
    Why, Workspace, WorkspaceId, Workspaces, check_claim, check_claims, claim_matching, claims_overlap, is_absolute,
};

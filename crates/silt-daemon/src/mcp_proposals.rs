//! An agent proposes an MCP server, and the person decides in the chat
//! (ADR 0224); and the servers a thread's agent used that aren't set up on
//! this machine.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use silt_proto::AgentState;
use silt_types::ThreadId;
use tokio::sync::{oneshot, watch};

use crate::core::{Core, CoreError, Event, now_ms, to_response};
use crate::design::{read_capped, write_atomically};
use crate::mcp_servers::{
    McpProposal, McpServer, MissingServer, OAuthSetup, ProbeNeeds, ProposalState, ServerSignIn, agent_name_ok,
};
use crate::protocol::{BusEvent, Response};

/// Where proposals are kept, answered ones too, so a thread's card still
/// says what came of it after a restart; never synced.
const FILE: &str = "mcp-proposals.json";
/// How long the agent's call waits for the person before it's told to
/// check back.
const HOLD: Duration = Duration::from_secs(10 * 60);
/// How long a probe of a proposed URL may take before it's taken as
/// needing nothing.
const PROBE: Duration = Duration::from_secs(30);
/// How long the person may take to sign in once they chose to add it.
const SIGN_IN: Duration = Duration::from_secs(15 * 60);
const SIGN_IN_POLL: Duration = Duration::from_secs(2);
/// The answered proposals kept, newest.
const KEPT: usize = 500;
const WHY_CHARS: usize = 1000;

/// This machine's proposals, and what waits on them.
#[derive(Default)]
pub(crate) struct Proposals {
    list: Vec<McpProposal>,
    /// Each open proposal's state, for the agent's calls waiting on it.
    told: HashMap<u64, watch::Sender<ProposalState>>,
    /// Threads whose agent starts again with the servers added to it once
    /// its turn ends, with their names.
    restarts: HashMap<ThreadId, Vec<String>>,
}

impl Proposals {
    /// The kept proposals; a sign-in Silt stopped waiting on is asked again.
    pub(crate) fn load(data_dir: &Path) -> Self {
        let mut list: Vec<McpProposal> =
            read_capped(&data_dir.join(FILE), 8 << 20).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
        for proposal in &mut list {
            if proposal.state == ProposalState::SigningIn {
                proposal.state = ProposalState::Asking;
            }
        }
        Self { list, ..Self::default() }
    }

    fn save(&mut self, data_dir: &Path) {
        let answered = self.list.iter().filter(|proposal| settled(&proposal.state)).count();
        if answered > KEPT {
            let mut over = answered - KEPT;
            self.list.retain(|proposal| {
                let drop = over > 0 && settled(&proposal.state);
                over -= usize::from(drop);
                !drop
            });
        }
        let written = serde_json::to_vec_pretty(&self.list)
            .map_err(|error| CoreError::Invalid(error.to_string()))
            .and_then(|json| write_atomically(&data_dir.join(FILE), &json));
        if let Err(error) = written {
            tracing::warn!(%error, "keeping the MCP server proposals failed");
        }
    }

    fn get(&self, id: u64) -> Option<&McpProposal> {
        self.list.iter().find(|proposal| proposal.id == id)
    }

    /// Whether a proposal of the thread's waits on the person.
    pub(crate) fn waiting_in(&self, thread: &str) -> bool {
        self.list.iter().any(|proposal| proposal.thread == thread && !settled(&proposal.state))
    }

    /// The thread's proposal of `name` that waits on the person.
    fn open(&self, thread: &str, name: &str) -> Option<u64> {
        self.list
            .iter()
            .find(|proposal| proposal.thread == thread && proposal.server.name == name && !settled(&proposal.state))
            .map(|proposal| proposal.id)
    }

    fn set(&mut self, id: u64, state: ProposalState) {
        if let Some(proposal) = self.list.iter_mut().find(|proposal| proposal.id == id) {
            proposal.state = state.clone();
        }
        if let Some(told) = self.told.get(&id) {
            told.send_replace(state.clone());
        }
        if settled(&state) {
            self.told.remove(&id);
        }
    }
}

/// Whether the person has decided, and nothing more comes of it.
fn settled(state: &ProposalState) -> bool {
    !matches!(state, ProposalState::Asking | ProposalState::SigningIn)
}

/// A server as an agent may propose it: a name and where it is, nothing
/// else the agent sent.
fn proposed(server: McpServer) -> Result<McpServer, CoreError> {
    let McpServer { name, command, args, url, .. } = server;
    if !agent_name_ok(&name) {
        return Err(CoreError::Invalid(format!(
            "{name:?} can't name a server: use 1 to 64 letters, digits, - and _, and neither silt nor computer"
        )));
    }
    let given = |text: Option<String>| text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
    let (url, command) = (given(url), given(command));
    if url.is_some() == command.is_some() {
        return Err(CoreError::Invalid("give the server's url or its command, not both".into()));
    }
    if url.as_deref().is_some_and(|url| !(url.starts_with("https://") || url.starts_with("http://"))) {
        return Err(CoreError::Invalid("a remote server's url starts with https://".into()));
    }
    let args = if command.is_some() { args } else { Vec::new() };
    Ok(McpServer { name, command, args, url, ..McpServer::default() })
}

/// Why `server` can't be proposed in `workspace`: a server by its name is
/// set up already, or the person declined it in this thread before.
fn refused(server: &McpServer, set_up: &[McpServer], workspace: &str, earlier: &[&McpProposal]) -> Option<String> {
    let name = &server.name;
    if let Some(kept) = set_up.iter().find(|kept| &kept.name == name) {
        return Some(if kept.on_in(workspace) {
            format!(
                "{name} is set up already and on in this workspace: its tools are mcp__{name}__<tool>. If you don't have them, \
                 you started before it was added; the person can restart you."
            )
        } else {
            format!(
                "{name} is set up on this machine, but not on in this workspace. The person turns it on in Settings › Plugins › \
                 MCP servers; ask them to rather than proposing it again."
            )
        });
    }
    earlier
        .iter()
        .any(|proposal| &proposal.server.name == name && proposal.state == ProposalState::Declined)
        .then(|| format!("The person said not now to {name} in this thread. Don't propose it again here; carry on without it."))
}

/// What the agent's call answers once `proposal` is decided, or it waited
/// as long as it may; `restarts` when Silt runs the agent, and so starts it
/// again with the server.
fn said(proposal: &McpProposal, restarts: bool) -> String {
    let name = &proposal.server.name;
    match &proposal.state {
        ProposalState::Added if restarts => format!(
            "The person added {name}, on in this workspace. Silt restarts you with its tools once this turn ends, resuming this \
             conversation: finish this turn, and its tools are there in your next one as mcp__{name}__<tool>."
        ),
        ProposalState::Added => format!(
            "The person added {name}, on in this workspace. It reaches you on your next start, with its tools as \
             mcp__{name}__<tool>; ask the person to restart you to use it now."
        ),
        ProposalState::Declined => {
            format!("The person said not now to {name}. Don't propose it again in this thread; carry on without it.")
        }
        ProposalState::Failed { why } => format!("{name} wasn't added: {why}"),
        ProposalState::Asking | ProposalState::SigningIn => format!(
            "The person hasn't decided on {name} yet (proposal {}). Call silt_mcp_add again with the same name to wait on \
             their answer; don't propose another.",
            proposal.id
        ),
    }
}

/// What the agent is told when it starts again with `names`. The web UI
/// reads it back to draw the restart in the chat (`restartedWith` in
/// `web/src/mcpProposals.ts`): keep the two alike.
fn resume_note(names: &[String]) -> String {
    let tools: Vec<String> = names.iter().map(|name| format!("{name}'s as mcp__{name}__<tool>")).collect();
    format!(
        "The person added the MCP server{} you proposed, {}: their tools are now yours, {}. You were restarted for this; \
         carry on where you left off.",
        if names.len() == 1 { "" } else { "s" },
        names.join(" and "),
        tools.join(", ")
    )
}

/// `server` set up from `proposal`, on in its workspace: added, or turned
/// on there when the person set the same server up since.
fn set_up(data_dir: &Path, proposal: &McpProposal) -> Result<McpServer, CoreError> {
    let mut list = crate::mcp_servers::servers(data_dir);
    let name = &proposal.server.name;
    let server = match list.iter_mut().find(|kept| &kept.name == name) {
        Some(kept) if kept.target() != proposal.server.target() => {
            return Err(CoreError::Invalid(format!("a server named {name} was set up since, at {}", kept.target())));
        }
        Some(kept) => {
            if !kept.on_in(&proposal.workspace) {
                kept.workspaces.push(proposal.workspace.clone());
            }
            kept.clone()
        }
        None => {
            let mut server = proposal.server.clone();
            server.workspaces = vec![proposal.workspace.clone()];
            if matches!(proposal.needs, ProbeNeeds::OAuth { .. }) {
                server.oauth = Some(OAuthSetup::default());
            }
            // A local server runs in a sandbox of its own where Silt has one.
            if server.command.is_some() {
                server.sandboxed = true;
                server.sandboxed = crate::mcp_servers::unavailable(&server).is_none();
            }
            list.push(server.clone());
            server
        }
    };
    crate::mcp_servers::set_servers(data_dir, &list)?;
    Ok(server)
}

/// Takes back what [`set_up`] did for a sign-in the person cancelled.
fn take_back(data_dir: &Path, proposal: &McpProposal) -> Result<(), CoreError> {
    let mut list = crate::mcp_servers::servers(data_dir);
    let Some(at) = list.iter().position(|kept| kept.name == proposal.server.name && kept.target() == proposal.server.target())
    else {
        return Ok(());
    };
    list[at].workspaces.retain(|on| on != &proposal.workspace);
    if list[at].workspaces.is_empty() && list[at].pages.values().all(|on| !on) {
        list.remove(at);
    }
    crate::mcp_servers::set_servers(data_dir, &list)
}

/// The servers a thread's tool calls used, by their names and texts, that
/// aren't among `set_up`: each once, in the order first used, with where it
/// was when the thread's agent proposed it.
pub(crate) fn missing<'a>(calls: impl IntoIterator<Item = (&'a str, &'a str)>, set_up: &HashSet<&str>) -> Vec<MissingServer> {
    let own = [silt_agents::SILT_SERVER, silt_agents::COMPUTER_SERVER];
    let mut found: Vec<MissingServer> = Vec::new();
    let mut targets: HashMap<String, String> = HashMap::new();
    for (name, text) in calls {
        if name == "silt_mcp_add" || name.ends_with("__silt_mcp_add") {
            if let Some((proposed, target)) = proposed_in(text) {
                targets.insert(proposed, target);
            }
            continue;
        }
        let Some((server, _tool)) = name.strip_prefix("mcp__").and_then(|rest| rest.split_once("__")) else { continue };
        if server.is_empty() || own.contains(&server) || set_up.contains(server) || found.iter().any(|seen| seen.name == server) {
            continue;
        }
        found.push(MissingServer { name: server.to_owned(), target: None });
    }
    for server in &mut found {
        server.target = targets.remove(&server.name);
    }
    found
}

/// The server a `silt_mcp_add` call's text, its name then its input,
/// proposed, and where it is.
fn proposed_in(text: &str) -> Option<(String, String)> {
    let input: serde_json::Value = serde_json::from_str(text.split_once(' ')?.1).ok()?;
    let name = input["name"].as_str()?.to_owned();
    let target = match (input["url"].as_str(), input["command"].as_str()) {
        (Some(url), _) => url.to_owned(),
        (None, Some(command)) => std::iter::once(command)
            .chain(input["args"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        (None, None) => return None,
    };
    Some((name, target))
}

impl Core {
    /// The run's agent proposes `server`: answered once the person decides.
    pub(crate) async fn mcp_propose(&mut self, token: &str, server: McpServer, why: String, reply: oneshot::Sender<Response>) {
        let asked = async {
            let (thread, workspace, _) = self.run_of(token).await?;
            let server = proposed(server)?;
            let thread = thread.to_string();
            if let Some(open) = self.mcp_proposals.open(&thread, &server.name) {
                return Ok(Err(open));
            }
            let earlier: Vec<&McpProposal> =
                self.mcp_proposals.list.iter().filter(|proposal| proposal.thread == thread).collect();
            if let Some(why) = refused(&server, &crate::mcp_servers::servers(&self.data_dir), &workspace, &earlier) {
                return Err(CoreError::Invalid(why));
            }
            Ok::<_, CoreError>(Ok((thread, workspace, server)))
        }
        .await;
        let (thread, workspace, server) = match asked {
            Ok(Ok(asked)) => asked,
            Ok(Err(open)) => return self.answer_when_decided(open, reply),
            Err(error) => {
                let _ = reply.send(to_response::<()>(Err(error)));
                return;
            }
        };
        let why: String = why.trim().chars().take(WHY_CHARS).collect();
        // Only a URL is asked: a command the agent proposed never runs before the person agrees.
        let probe = server.url.is_some().then(|| self.mcp_probe(server.target()).ok()).flatten();
        let events = self.events.clone();
        tokio::spawn(async move {
            let needs = match probe {
                Some(probe) => match tokio::time::timeout(PROBE, probe).await {
                    Ok(Ok(probed)) => probed.needs,
                    _ => ProbeNeeds::Nothing,
                },
                None => ProbeNeeds::Nothing,
            };
            let job: crate::sides::Job = Box::new(move |core: &mut Core| {
                Box::pin(async move { core.mcp_proposed(thread, workspace, server, why, needs, reply) })
            });
            let _ = events.send(Event::Job { name: "mcp: proposed", job });
        });
    }

    /// Keeps a proposal once what it needs is known, and waits on the person.
    fn mcp_proposed(
        &mut self,
        thread: String,
        workspace: String,
        server: McpServer,
        why: String,
        needs: ProbeNeeds,
        reply: oneshot::Sender<Response>,
    ) {
        // Proposed twice at once, the second waits on the first.
        if let Some(open) = self.mcp_proposals.open(&thread, &server.name) {
            return self.answer_when_decided(open, reply);
        }
        let agent = self
            .find_thread(&thread)
            .ok()
            .and_then(|id| self.acp.get(&id))
            .map_or_else(|| "The agent".to_owned(), |run| run.info.name.clone());
        let id = self.mcp_proposals.list.iter().map(|proposal| proposal.id).max().unwrap_or(0) + 1;
        self.mcp_proposals.list.push(McpProposal {
            id,
            thread: thread.clone(),
            agent,
            workspace,
            server,
            why,
            needs,
            state: ProposalState::Asking,
            created_ms: now_ms(),
        });
        self.mcp_proposals.save(&self.data_dir);
        self.announce(BusEvent::McpProposals { thread });
        self.announce(BusEvent::Threads);
        self.answer_when_decided(id, reply);
    }

    /// Answers the agent's call once proposal `id` is decided, or after
    /// [`HOLD`] with its still waiting.
    fn answer_when_decided(&mut self, id: u64, reply: oneshot::Sender<Response>) {
        let Some(proposal) = self.mcp_proposals.get(id).cloned() else {
            let _ = reply.send(Response::error(format!("no proposal {id}")));
            return;
        };
        let restarts = self.find_thread(&proposal.thread).is_ok_and(|thread| self.acp.contains_key(&thread));
        let mut told = self.mcp_proposals.told.entry(id).or_insert_with(|| watch::channel(proposal.state.clone()).0).subscribe();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(HOLD, told.wait_for(settled)).await;
            let decided = McpProposal { state: told.borrow().clone(), ..proposal };
            let _ = reply.send(Response::ok(said(&decided, restarts)));
        });
    }

    pub(crate) fn mcp_proposals(&self, thread: Option<&str>) -> Result<Vec<McpProposal>, CoreError> {
        let thread = thread.map(|thread| self.find_thread(thread)).transpose()?.map(|thread| thread.to_string());
        Ok(self
            .mcp_proposals
            .list
            .iter()
            .filter(|proposal| match &thread {
                Some(thread) => &proposal.thread == thread,
                None => !settled(&proposal.state),
            })
            .cloned()
            .collect())
    }

    pub(crate) async fn mcp_proposal_answer(&mut self, id: u64, accept: bool, reply: oneshot::Sender<Response>) {
        let answered = self.answer_proposal(id, accept).await;
        let _ = reply.send(to_response(answered));
    }

    /// Not now declines it, or cancels a sign-in under way; add sets the
    /// server up, signing in first when it needs to.
    async fn answer_proposal(&mut self, id: u64, accept: bool) -> Result<ProposalState, CoreError> {
        let proposal = self.mcp_proposals.get(id).cloned().ok_or_else(|| CoreError::Invalid(format!("no proposal {id}")))?;
        let state = match (&proposal.state, accept) {
            (ProposalState::Asking, false) => ProposalState::Declined,
            (ProposalState::SigningIn, false) => {
                take_back(&self.data_dir, &proposal)?;
                ProposalState::Asking
            }
            (ProposalState::Asking, true) => {
                let server = set_up(&self.data_dir, &proposal)?;
                self.announce(BusEvent::Plugins);
                if matches!(proposal.needs, ProbeNeeds::OAuth { .. }) {
                    self.wait_for_sign_in(id, server);
                    ProposalState::SigningIn
                } else {
                    ProposalState::Added
                }
            }
            _ => return Err(CoreError::Invalid(format!("proposal {id} was answered already"))),
        };
        self.proposal_moved(id, state.clone()).await;
        Ok(state)
    }

    async fn proposal_moved(&mut self, id: u64, state: ProposalState) {
        self.mcp_proposals.set(id, state.clone());
        self.mcp_proposals.save(&self.data_dir);
        let Some(proposal) = self.mcp_proposals.get(id).cloned() else { return };
        self.announce(BusEvent::McpProposals { thread: proposal.thread.clone() });
        self.announce(BusEvent::Threads);
        if state == ProposalState::Added {
            self.restart_with_server(&proposal).await;
        }
    }

    /// Waits off the core for the person to finish signing in to `server`.
    fn wait_for_sign_in(&self, id: u64, server: McpServer) {
        let (data_dir, events) = (self.data_dir.clone(), self.events.clone());
        tokio::spawn(async move {
            let signed_in = tokio::time::timeout(SIGN_IN, async {
                loop {
                    let (data_dir, server) = (data_dir.clone(), server.clone());
                    let state = tokio::task::spawn_blocking(move || crate::mcp_oauth::sign_in_state(&data_dir, &server)).await;
                    if matches!(state, Ok(ServerSignIn::SignedIn { .. })) {
                        return;
                    }
                    tokio::time::sleep(SIGN_IN_POLL).await;
                }
            })
            .await
            .is_ok();
            let job: crate::sides::Job =
                Box::new(move |core: &mut Core| Box::pin(async move { core.proposal_signed_in(id, signed_in).await }));
            let _ = events.send(Event::Job { name: "mcp: proposal signed in", job });
        });
    }

    async fn proposal_signed_in(&mut self, id: u64, signed_in: bool) {
        // The person cancelled meanwhile.
        if self.mcp_proposals.get(id).is_none_or(|proposal| proposal.state != ProposalState::SigningIn) {
            return;
        }
        let state = if signed_in {
            ProposalState::Added
        } else {
            ProposalState::Failed {
                why: "signing in didn't finish within 15 minutes; the person can sign in from Settings › Plugins › MCP servers"
                    .into(),
            }
        };
        self.proposal_moved(id, state).await;
    }

    /// Starts the thread's agent again with the server added, now if it's
    /// between turns or once its turn ends; one Silt doesn't run, or that
    /// stopped, has it on its next start.
    async fn restart_with_server(&mut self, proposal: &McpProposal) {
        let Ok(thread) = self.find_thread(&proposal.thread) else { return };
        if !self.acp.contains_key(&thread) {
            return;
        }
        match self.agent_state(thread) {
            None | Some(AgentState::Stopped | AgentState::Error) => {}
            Some(state) => {
                self.mcp_proposals.restarts.entry(thread).or_default().push(proposal.server.name.clone());
                if state == AgentState::Idle {
                    self.restart_for_servers(thread).await;
                }
            }
        }
    }

    /// Restarts the thread's agent, resuming its session, if servers were
    /// added to it since it started (ADR 0224). Answers whether it did.
    pub(crate) async fn restart_for_servers(&mut self, thread: ThreadId) -> bool {
        let Some(names) = self.mcp_proposals.restarts.remove(&thread) else { return false };
        self.restart_resuming(thread, silt_agents::notice(&resume_note(&names))).await
    }

    pub(crate) async fn mcp_servers_missing(&self, thread: &str) -> Result<Vec<MissingServer>, CoreError> {
        let thread = self.find_thread(thread)?;
        let set_up = crate::mcp_servers::servers(&self.data_dir);
        let names: HashSet<&str> = set_up.iter().map(|server| server.name.as_str()).collect();
        let entries = self.history_entries(thread);
        let calls =
            entries.iter().filter_map(|(_, entry)| entry.tool.as_ref().map(|tool| (tool.name.as_str(), entry.text.as_str())));
        Ok(missing(calls, &names))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str) -> McpServer {
        McpServer { name: name.into(), url: Some(format!("https://{name}.example/mcp")), ..McpServer::default() }
    }

    fn proposal(id: u64, server: McpServer, state: ProposalState) -> McpProposal {
        McpProposal {
            id,
            thread: "t1".into(),
            agent: "agy".into(),
            workspace: "personal".into(),
            server,
            why: "music".into(),
            needs: ProbeNeeds::Nothing,
            state,
            created_ms: 0,
        }
    }

    #[test]
    fn a_proposal_keeps_only_a_name_and_where_the_server_is() {
        let sent = McpServer {
            pass_env: vec!["HOME".into()],
            workspaces: vec!["*".into()],
            args: vec!["-y".into()],
            ..remote("elevenlabs")
        };
        let kept = proposed(sent).expect("a server");
        assert_eq!(kept, remote("elevenlabs"), "nothing the agent may not choose, nor a command's args for a URL");
        let local = McpServer {
            name: "blender".into(),
            command: Some(" uvx ".into()),
            args: vec!["blender-mcp".into()],
            ..McpServer::default()
        };
        assert_eq!(proposed(local).expect("a server").target(), "uvx blender-mcp");
        assert!(proposed(McpServer { name: "x".into(), ..McpServer::default() }).is_err(), "neither");
        assert!(proposed(McpServer { command: Some("x".into()), ..remote("x") }).is_err(), "both");
        assert!(proposed(remote("silt")).is_err(), "Silt's own name");
        assert!(proposed(McpServer { url: Some("file:///etc".into()), ..remote("x") }).is_err());
    }

    #[test]
    fn a_server_set_up_or_declined_in_the_thread_is_refused() {
        let on = McpServer { workspaces: vec!["personal".into()], ..remote("a") };
        let off = remote("b");
        let set_up = [on, off];
        assert!(refused(&remote("a"), &set_up, "personal", &[]).is_some_and(|why| why.contains("on in this workspace")));
        assert!(refused(&remote("b"), &set_up, "personal", &[]).is_some_and(|why| why.contains("Settings")));
        let declined = proposal(1, remote("c"), ProposalState::Declined);
        assert!(refused(&remote("c"), &set_up, "personal", &[&declined]).is_some_and(|why| why.contains("not now")));
        let failed = proposal(2, remote("d"), ProposalState::Failed { why: "x".into() });
        assert_eq!(refused(&remote("d"), &set_up, "personal", &[&failed]), None, "only a no is final");
    }

    #[test]
    fn the_agent_hears_what_came_of_its_proposal() {
        let asked = proposal(7, remote("eleven"), ProposalState::Asking);
        assert!(said(&asked, true).contains("silt_mcp_add again"));
        let added = McpProposal { state: ProposalState::Added, ..asked.clone() };
        assert!(said(&added, true).contains("restarts you"));
        assert!(said(&added, false).contains("next start"));
        let declined = McpProposal { state: ProposalState::Declined, ..asked };
        assert!(said(&declined, true).contains("Don't propose it again"));
    }

    #[test]
    fn servers_a_thread_used_that_arent_here_are_missing() {
        let add = r#"mcp__silt__silt_mcp_add {"name":"eleven","url":"https://eleven.example/mcp","why":"x"}"#;
        let calls = [
            ("mcp__silt__silt_history_read", "mcp__silt__silt_history_read {}"),
            ("mcp__silt__silt_mcp_add", add),
            ("mcp__eleven__compose", "mcp__eleven__compose {}"),
            ("mcp__x__y", "mcp__x__y {}"),
            ("mcp__eleven__price", "mcp__eleven__price {}"),
            ("mcp__computer__click", "mcp__computer__click {}"),
            ("mcp__here__z", "mcp__here__z {}"),
            ("Bash", "Bash {}"),
        ];
        let set_up = HashSet::from(["here"]);
        assert_eq!(
            missing(calls, &set_up),
            [
                MissingServer { name: "eleven".into(), target: Some("https://eleven.example/mcp".into()) },
                MissingServer { name: "x".into(), target: None },
            ]
        );
    }

    #[test]
    fn a_sign_in_silt_stopped_waiting_on_is_asked_again_after_a_restart() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut kept = Proposals {
            list: vec![proposal(1, remote("a"), ProposalState::SigningIn), proposal(2, remote("b"), ProposalState::Declined)],
            ..Proposals::default()
        };
        kept.save(dir.path());
        let loaded = Proposals::load(dir.path());
        let states: Vec<ProposalState> = loaded.list.iter().map(|proposal| proposal.state.clone()).collect();
        assert_eq!(states, [ProposalState::Asking, ProposalState::Declined]);
    }
}

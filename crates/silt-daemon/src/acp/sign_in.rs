//! Signing a thread's agent in when its own sign-in expired (ADR 0056): the
//! card's state, the sign-in program, and starting the agent again once it
//! signed in.

use silt_acp::registry::{self, AgentCommand};
use silt_acp::{SignInHow, SignInMethod};
use silt_agents::sign_in::{Login, LoginEvent, LoginScreen};
use silt_proto::{AgentState, SignInAsked, SignInChoice, SignInShown};

use silt_types::ThreadId;

use super::{AcpEvent, AcpRun, RunStart, send, spawn_agent};
use crate::core::{Core, CoreError, Event};
use crate::protocol::CopilotSignIn;

#[derive(Clone)]
pub(crate) enum CopilotAuth {
    Saved,
    Session(String),
}

pub(super) fn copilot_gateway(id: &str, reach: &silt_workspace::Reach) -> bool {
    use silt_workspace::Network;
    reach.backend == silt_workspace::Backend::Seatbelt
        && id == registry::COPILOT_AGENT
        && matches!(reach.network, Network::Gateway | Network::Full)
}

pub(super) fn copilot_account(lookup: &dyn Fn(&str) -> Option<String>) -> Option<silt_agents::KeyringKey> {
    super::native_agent(registry::COPILOT_AGENT)?.keyring_keys(&silt_os::home_dir()?, lookup).into_iter().next()
}

pub(super) fn read_copilot(account: Option<silt_agents::KeyringKey>) -> Option<String> {
    let account = account?;
    for user in account.users {
        match silt_os::keyring_secret(account.service, &user) {
            Ok(Some(key)) if !key.trim().is_empty() => return Some(key.trim().to_owned()),
            Ok(_) => continue,
            Err(_) => return None,
        }
    }
    None
}

/// How much of a sign-in's output is kept, from its end.
const KEPT_OUTPUT: usize = 256 * 1024;

const NO_KEYCHAIN: &str = "Copilot couldn't keep its sign-in in the system keychain, as happens when Silt was started over SSH \
     or no keyring (Secret Service) runs, and asked to save it in plain text instead. Silt said no. Start Silt from your desktop \
     session and sign in again, run `copilot login` in a terminal to choose plain text yourself, or run the thread in Silt's \
     sandbox and use a session token.";

const NO_KEYCHAIN_IN_SANDBOX: &str = "Copilot couldn't use Keychain. Use a session token instead of saving it in plain text.";

/// Copilot asks this when it can't keep its sign-in in the system keychain,
/// and waits on an answer the card has no way to give.
fn asks_to_store_in_plain_text(agent: &str, output: &[u8]) -> bool {
    let copilot = super::native_agent(agent).is_some_and(|agent| agent.id() == silt_agents::copilot::AGENT);
    let tail = LoginScreen::read(output).tail.to_ascii_lowercase();
    copilot && (tail.contains("plain text") || tail.contains("plaintext"))
}

/// Answers no for the person, who never chose to keep a token in plain text.
fn decline_plain_text(running: &mut Running) {
    if let Some(mut login) = running.login.take() {
        let _ = login.type_line("N");
        // Dropping it kills it: it's given a moment to read the answer and end by itself first.
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(login);
        });
    }
}

/// The agent needs signing in: the ways it lists, and the sign-in under way.
#[derive(Debug, Default)]
pub(super) struct SignIn {
    copilot_gateway: bool,
    methods: Vec<SignInMethod>,
    running: Option<Running>,
    failed: Option<String>,
    /// The agent runs in Silt's sandbox, and signs in to the folder of its
    /// own there (ADR 0215).
    sandboxed: bool,
    /// Silt removed a token it kept for the agent, so it asks again.
    asked_again: bool,
}

#[derive(Debug)]
struct Running {
    method: String,
    /// Which sign-in reports, so a cancelled one's late events are ignored.
    token: u64,
    /// The program, for a terminal method; none while the agent signs in by
    /// itself.
    login: Option<Login>,
    output: Vec<u8>,
    code_sent: bool,
    /// What it printed before the last code was typed into it.
    typed_at: Option<usize>,
    cancelled: bool,
}

impl Running {
    /// What the sign-in printed: kept from its end, and a code it says
    /// failed while it waits ends it.
    fn took(&mut self, chunk: Vec<u8>) {
        self.output.extend(chunk);
        let over = self.output.len().saturating_sub(KEPT_OUTPUT);
        self.output.drain(..over);
        self.typed_at = self.typed_at.map(|at| at.saturating_sub(over));
        let screen = LoginScreen::read(&self.output);
        // A code pasted back was taken once the program says more.
        self.code_sent &= screen.asks_code;
        let since_typed = self.typed_at.map(|at| LoginScreen::read(&self.output[at..]));
        if since_typed.as_ref().and_then(LoginScreen::failure).is_some() && screen.failure().is_some() {
            self.typed_at = None;
            if let Some(login) = self.login.as_mut() {
                login.stop();
            }
        }
    }
}

impl SignIn {
    pub(super) fn copilot(saved: bool, failed: bool) -> Self {
        let choice = |id: &str, name: &str| SignInMethod {
            id: id.into(),
            name: name.into(),
            description: None,
            how: SignInHow::Terminal { args: vec![], env: vec![] },
        };
        let mut methods = Vec::new();
        if saved {
            methods.push(choice("silt-copilot-saved", "Use saved sign-in"));
        }
        methods.push(choice("silt-copilot-github", "Sign in with GitHub"));
        methods.push(choice("silt-copilot-session", "Use a session token"));
        Self {
            copilot_gateway: true,
            methods,
            failed: failed
                .then(|| "Silt couldn't read the saved sign-in from Keychain. Try again or use a session token.".into()),
            ..Self::default()
        }
    }

    pub(super) fn asked(&self, agent_id: &str) -> SignInAsked {
        SignInAsked {
            methods: self
                .methods
                .iter()
                .map(|method| SignInChoice {
                    id: method.id.clone(),
                    name: method.name.clone(),
                    description: method.description.clone(),
                    by_agent: method.how == SignInHow::Agent,
                })
                .collect(),
            running: self.running.as_ref().map(|running| {
                let screen = LoginScreen::read(&running.output);
                // The browser can open without leaving a readable prompt in the terminal.
                let accepts_code = matches!(running.method.as_str(), "claude-ai-login" | "console-login")
                    || (agent_id == registry::ANTIGRAVITY_AGENT && running.method == "terminal-login");
                let browser_code =
                    accepts_code && !running.output.is_empty() && screen.code.is_none() && running.typed_at.is_none();
                SignInShown {
                    method: running.method.clone(),
                    link: screen.link,
                    code: screen.code,
                    asks_code: !self.copilot_gateway && (screen.asks_code || browser_code) && !running.code_sent,
                    code_sent: running.code_sent,
                    tail: if self.copilot_gateway { String::new() } else { screen.tail },
                }
            }),
            failed: self.failed.clone(),
            sandboxed: self.sandboxed,
            asked_again: self.asked_again,
        }
    }

    /// The agent signing in by itself, when it is.
    pub(super) fn by_agent(&self) -> bool {
        self.running.as_ref().is_some_and(|running| running.login.is_none())
    }

    /// The agent exited, `why` if it said: a sign-in it ran itself ended
    /// with it, as when it can't open a browser, and the ways to sign in
    /// are offered again rather than waiting on it forever.
    pub(super) fn agent_exited(&mut self, name: &str, why: Option<&str>) {
        if !self.by_agent() {
            return;
        }
        self.running = None;
        self.failed = Some(match why {
            Some(why) => format!("{name} didn't sign in: {why}"),
            None => format!("{name} stopped before it signed in"),
        });
    }
}

/// The program a terminal method runs: the agent's own command with the
/// method's arguments, or the one it names.
#[derive(Debug, PartialEq, Eq)]
struct LoginCommand {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
}

fn copilot_device_login(mut command: AgentCommand) -> LoginCommand {
    if command.args.last().is_some_and(|arg| arg == "--acp") {
        command.args.pop();
    }
    command.args.extend(["login".to_owned(), "--device-code".to_owned()]);
    // Otherwise `login` can silently use an unrelated GitHub CLI token.
    command.env.retain(|(name, _)| {
        !matches!(name.as_str(), "COPILOT_GITHUB_TOKEN" | "GITHUB_TOKEN" | "GH_TOKEN" | "COPILOT_GH_HOST" | "GH_HOST")
    });
    LoginCommand { program: command.program, args: command.args, env: command.env }
}

fn program_for(agent_id: &str, how: &SignInHow, command: &AgentCommand) -> Option<LoginCommand> {
    match how {
        SignInHow::Terminal { args, env } => Some(LoginCommand {
            program: command.program.clone(),
            args: command.args.iter().chain(args).cloned().collect(),
            env: env.clone(),
        }),
        SignInHow::Program { program, args, env } => {
            let mut args = args.clone();
            // Its browser flow calls back to 127.0.0.1, which only a browser on this machine reaches.
            if agent_id.contains("copilot") && args == ["login"] {
                args.push("--device-code".to_owned());
            }
            Some(LoginCommand { program: program.clone(), args, env: env.clone() })
        }
        SignInHow::Agent => None,
    }
}

/// The methods a person can follow from a card. Claude's adapter offers its
/// whole terminal UI (`--cli` alone) once a sign-in was made, where the
/// person would type `/login`; its `auth login`, which it offers before
/// any, signs in the same way and asks only for the code, so that's offered
/// instead.
fn followable(agent_id: &str, methods: Vec<SignInMethod>) -> Vec<SignInMethod> {
    let whole_ui = |method: &SignInMethod| matches!(&method.how, SignInHow::Terminal { args, .. } if args == &["--cli"]);
    if !agent_id.contains("claude") || !methods.iter().any(whole_ui) {
        return methods;
    }
    let mut followable = Vec::new();
    for method in methods {
        let SignInHow::Terminal { env, .. } = &method.how else {
            followable.push(method);
            continue;
        };
        if !whole_ui(&method) {
            followable.push(method);
            continue;
        }
        let login = |id: &str, name: &str, description: &str, flag: &str| SignInMethod {
            id: id.to_owned(),
            name: name.to_owned(),
            description: Some(description.to_owned()),
            how: SignInHow::Terminal { args: ["--cli", "auth", "login", flag].map(str::to_owned).to_vec(), env: env.clone() },
        };
        followable.push(login("claude-ai-login", "Claude Subscription", "Use Claude subscription", "--claudeai"));
        followable.push(login("console-login", "Anthropic Console", "Use Anthropic Console (API usage billing)", "--console"));
    }
    let mut seen = std::collections::HashSet::new();
    followable.retain(|method| seen.insert(method.id.clone()));
    followable
}

/// The methods for an agent in Silt's sandbox, which signs in to the folder
/// of its own there: said so, as the agent's commands can read it (ADR 0215).
fn in_sandbox(agent_id: &str, methods: Vec<SignInMethod>) -> Vec<SignInMethod> {
    if !super::native_agent(agent_id).is_some_and(|agent| agent.own_config().is_some()) {
        return methods;
    }
    methods
        .into_iter()
        .map(|mut method| {
            if let Some(description) = &method.description {
                method.description = Some(format!("{description}, signed in inside the sandbox"));
            }
            method
        })
        .collect()
}

/// What a sign-in for an agent in the sandbox is told, so it signs in to the
/// folder the agent has there rather than the person's own.
fn sandbox_env(data_dir: &std::path::Path, agent_id: &str, account: Option<&str>) -> std::io::Result<Vec<(String, String)>> {
    let Some((variable, folder)) =
        super::native_agent(agent_id).and_then(|agent| crate::sandbox_sign_ins::folder(data_dir, agent, account))
    else {
        return Ok(Vec::new());
    };
    std::fs::create_dir_all(&folder)?;
    Ok(vec![(variable.to_owned(), folder.to_string_lossy().into_owned())])
}

/// Whether Silt removed a token it kept for the agent (ADR 0167), so its
/// card says why it asks again.
fn asked_again(data_dir: &std::path::Path, agent_id: &str) -> bool {
    super::native_agent(agent_id).is_some_and(|agent| crate::sandbox_sign_ins::asked_again(data_dir, agent.id()))
}

impl Core {
    /// The agent said it needs signing in; a prompt it refused goes again
    /// once it is.
    pub(super) async fn sign_in_needed(&mut self, thread: ThreadId, methods: Vec<SignInMethod>) -> Result<(), CoreError> {
        self.flush_acp(thread).await?;
        let isolated = self.research.role(thread).isolated();
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let failed = match &run.sign_in {
            Some(sign_in) if sign_in.by_agent() => Some(format!("{} didn't sign in", run.info.name)),
            Some(sign_in) => sign_in.failed.clone(),
            None => None,
        };
        if run.state == AgentState::Working {
            run.resend = run.last_prompt.take();
        }
        let agent_id = run.info.id.clone();
        let remembered = methods.clone();
        let methods = followable(&run.info.id, methods);
        let sandboxed = run.sandbox.is_some();
        let methods = if sandboxed { in_sandbox(&run.info.id, methods) } else { methods };
        let asked_again = sandboxed && asked_again(&self.data_dir, &run.info.id);
        run.sign_in =
            Some(if !isolated && run.sandbox.as_ref().is_some_and(|(reach, ..)| copilot_gateway(&run.info.id, reach)) {
                let mut card = SignIn::copilot(true, false);
                card.failed = Some("Copilot didn't accept this sign-in. Choose another way to sign in.".into());
                card
            } else {
                SignIn { methods, running: None, failed, sandboxed, asked_again, copilot_gateway: false }
            });
        run.error = None;
        // So an account can sign in later without a thread (ADR 0230).
        let mut seen = super::read_seen(&self.data_dir).remove(&agent_id).unwrap_or_default();
        seen.sign_in = remembered;
        self.keep_seen(agent_id, seen);
        Ok(())
    }

    fn signing_in(&mut self, selector: &str) -> Result<(ThreadId, &mut AcpRun), CoreError> {
        let thread = self.find_thread(selector)?;
        let run = self
            .acp
            .get_mut(&thread)
            .filter(|run| run.sign_in.is_some())
            .ok_or_else(|| CoreError::Invalid("the agent isn't waiting to be signed in".into()))?;
        Ok((thread, run))
    }

    pub(crate) async fn copilot_sign_in(&mut self, selector: &str, choice: CopilotSignIn) -> Result<&'static str, CoreError> {
        let (thread, run) = self.signing_in(selector)?;
        let card = run.sign_in.as_ref().expect("checked above");
        if !card.copilot_gateway || card.running.is_some() {
            return Err(CoreError::Invalid("not waiting for a Copilot sign-in".into()));
        }
        let auth = match choice {
            CopilotSignIn::Github => return self.start_sign_in(selector, "silt-copilot-github", true).await,
            CopilotSignIn::Saved if card.methods.iter().any(|m| m.id == "silt-copilot-saved") => CopilotAuth::Saved,
            CopilotSignIn::Saved => return Err(CoreError::Invalid("no saved Copilot sign-in is available".into())),
            CopilotSignIn::Session { token } => {
                if !token.starts_with("github_pat_")
                    || token.len() <= 11
                    || token.len() > 512
                    || !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Err(CoreError::Invalid("Enter a fine-grained GitHub token with Copilot Requests permission.".into()));
                }
                CopilotAuth::Session(token)
            }
        };
        run.sign_in = None;
        self.restart_agent(thread, None, Some(auth)).await;
        Ok("signing in")
    }

    pub(crate) async fn acp_sign_in(&mut self, selector: &str, method: &str) -> Result<&'static str, CoreError> {
        self.start_sign_in(selector, method, false).await
    }

    async fn start_sign_in(&mut self, selector: &str, method: &str, local_copilot: bool) -> Result<&'static str, CoreError> {
        let (thread, run) = self.signing_in(selector)?;
        let sign_in = run.sign_in.as_ref().expect("checked above");
        if sign_in.copilot_gateway != local_copilot {
            return Err(CoreError::Invalid("sign in to Copilot on this Mac".into()));
        }
        if sign_in.running.is_some() {
            return Err(CoreError::Invalid("a sign-in is under way; cancel it first".into()));
        }
        let chosen = sign_in
            .methods
            .iter()
            .find(|offered| offered.id == method)
            .cloned()
            .ok_or_else(|| CoreError::Invalid(format!("the agent lists no sign-in called {method}")))?;
        let (info, cwd, sandboxed, account) =
            (run.info.clone(), run.checkout.clone(), run.sandbox.is_some(), run.account.clone());
        self.next_token += 1;
        let token = self.next_token;
        if chosen.how == SignInHow::Agent {
            let run = self.acp.get_mut(&thread).expect("checked above");
            run.error = None;
            let sign_in = run.sign_in.as_mut().expect("checked above");
            sign_in.failed = None;
            sign_in.running = Some(Running {
                method: chosen.id.clone(),
                token,
                login: None,
                output: Vec::new(),
                code_sent: false,
                typed_at: None,
                cancelled: false,
            });
            self.restart_agent(thread, Some(chosen.id), None).await;
            return Ok("signing in");
        }
        let mut command =
            registry::command(&info, &self.data_dir).await.map_err(|error| CoreError::Invalid(error.to_string()))?;
        let mut inherited = registry::agent_environment(&info.id, &self.data_dir);
        inherited.append(&mut command.env);
        let LoginCommand { program, args, env } = if local_copilot {
            command.env = std::mem::take(&mut inherited);
            copilot_device_login(command)
        } else {
            program_for(&info.id, &chosen.how, &command).expect("a terminal method")
        };
        let own = if sandboxed {
            sandbox_env(&self.data_dir, &info.id, Some(account.as_str()))
                .map_err(|error| CoreError::Invalid(format!("couldn't make the sandbox's folder for {}: {error}", info.name)))?
        } else {
            Vec::new()
        };
        let account_env = self.account_env(&info.id, &account)?;
        let env: Vec<(String, String)> = inherited.into_iter().chain(env).chain(account_env).chain(own).collect();
        let (events, run_token) = (self.events.clone(), self.acp[&thread].run);
        let report = move |event| {
            let _ = events.send(Event::Acp { thread, run: run_token, event: AcpEvent::Login { token, event } });
        };
        let cwd = if local_copilot { &self.data_dir } else { &cwd };
        let login = Login::start(&program, &args, &env, cwd, report)
            .map_err(|error| CoreError::Invalid(format!("could not run {program}: {error}")))?;
        let run = self.acp.get_mut(&thread).expect("checked above");
        let sign_in = run.sign_in.as_mut().expect("checked above");
        sign_in.failed = None;
        sign_in.running = Some(Running {
            method: chosen.id,
            token,
            login: Some(login),
            output: Vec::new(),
            code_sent: false,
            typed_at: None,
            cancelled: false,
        });
        self.agent_changed(thread).await;
        Ok("signing in")
    }

    /// Types a code from the sign-in's page into the sign-in.
    pub(crate) async fn acp_sign_in_code(&mut self, selector: &str, code: &str) -> Result<&'static str, CoreError> {
        if code.trim().is_empty() || code.contains(['\n', '\r']) {
            return Err(CoreError::Invalid("paste the code on one line".into()));
        }
        let (thread, run) = self.signing_in(selector)?;
        let running = run.sign_in.as_mut().filter(|card| !card.copilot_gateway).and_then(|sign_in| sign_in.running.as_mut());
        let Some(running) = running.filter(|running| running.login.is_some()) else {
            return Err(CoreError::Invalid("no sign-in is waiting for a code".into()));
        };
        let login = running.login.as_mut().expect("checked above");
        login.type_line(code).map_err(|error| CoreError::Invalid(format!("could not pass the code on: {error}")))?;
        running.code_sent = true;
        running.typed_at = Some(running.output.len());
        self.agent_changed(thread).await;
        Ok("sent")
    }

    pub(crate) async fn acp_sign_in_cancel(&mut self, selector: &str) -> Result<&'static str, CoreError> {
        let (thread, run) = self.signing_in(selector)?;
        let sign_in = run.sign_in.as_mut().expect("checked above");
        match sign_in.running.as_mut() {
            Some(running) if running.login.is_some() => {
                running.cancelled = true;
                running.login.as_mut().expect("checked above").stop();
            }
            // The agent signing in by itself stops with it, and waits as it did.
            Some(_) => {
                sign_in.running = None;
                if let Some(handle) = run.handle.take() {
                    handle.send(silt_acp::Command::Stop);
                }
            }
            None => return Err(CoreError::Invalid("no sign-in is under way".into())),
        }
        self.agent_changed(thread).await;
        Ok("cancelled")
    }

    pub(super) async fn login_event(&mut self, thread: ThreadId, token: u64, event: LoginEvent) {
        let Some(run) = self.acp.get_mut(&thread) else { return };
        let name = run.info.name.clone();
        let Some(sign_in) = run.sign_in.as_mut() else { return };
        let Some(running) = sign_in.running.as_mut().filter(|running| running.token == token) else { return };
        match event {
            LoginEvent::Output(chunk) => {
                running.took(chunk);
                if asks_to_store_in_plain_text(&run.info.id, &running.output) {
                    decline_plain_text(running);
                    sign_in.running = None;
                    sign_in.failed = Some(if sign_in.copilot_gateway { NO_KEYCHAIN_IN_SANDBOX } else { NO_KEYCHAIN }.into());
                    self.agent_changed(thread).await;
                    return;
                }
                self.announce_agent(thread);
            }
            LoginEvent::Exited { success: true } if !running.cancelled => {
                let auth = sign_in.copilot_gateway.then_some(CopilotAuth::Saved);
                if sign_in.sandboxed
                    && let Some(agent) = super::native_agent(&run.info.id)
                {
                    crate::sandbox_sign_ins::signed_in_again(&self.data_dir, agent.id());
                }
                run.sign_in = None;
                self.restart_agent(thread, None, auth).await;
                self.research_signed_in(thread).await;
            }
            LoginEvent::Exited { .. } => {
                let cancelled = running.cancelled;
                let last = if sign_in.copilot_gateway {
                    None
                } else {
                    LoginScreen::read(&running.output).tail.lines().last().map(str::to_owned)
                };
                sign_in.running = None;
                sign_in.failed = (!cancelled).then(|| match last {
                    Some(last) => format!("the sign-in ended without signing {name} in: {last}"),
                    None => format!("the sign-in ended without signing {name} in"),
                });
                self.agent_changed(thread).await;
            }
        }
    }

    /// How the thread's agent starts again: as its run first started, with
    /// its token, its workspace's environment and its local model.
    async fn start_again(&self, thread: ThreadId, load: Option<String>) -> Result<silt_acp::Start, CoreError> {
        let run = &self.acp[&thread];
        let workspace = self
            .workspaces()
            .get(&run.workspace)
            .cloned()
            .ok_or_else(|| CoreError::Invalid(format!("its workspace {} is gone", run.workspace)))?;
        let local_model = match &run.local_model {
            Some(model) => Some(self.models.installed(model).await?),
            None => None,
        };
        let computer = crate::workspaces::computer_profile(crate::workspaces::acp_computer(
            self.workspace_policy(workspace.id.as_str()).as_ref(),
            &run.info.id,
            run.sandbox.is_some(),
            run.computer,
        ));
        let isolated = self.research.role(thread).isolated();
        let account_env = self.account_env(&run.info.id, &run.account)?;
        let started_as = RunStart {
            agent: &run.info.id,
            token: &run.token,
            workspace: &workspace,
            local_model: local_model.as_ref(),
            computer,
            isolated,
            account_env: &account_env,
        };
        self.agent_start(thread, &run.checkout, load, started_as).await
    }

    /// Starts again an agent that waits to be signed in, now that another
    /// thread's sign-in serves it too.
    pub(crate) async fn signed_in_elsewhere(&mut self, thread: ThreadId) {
        let Some(run) = self.acp.get_mut(&thread) else { return };
        if run.sign_in.as_ref().is_none_or(|sign_in| sign_in.running.is_some()) {
            return;
        }
        run.sign_in = None;
        self.restart_agent(thread, None, None).await;
    }

    /// Starts the thread's agent again, loading its session, now that it
    /// signed in, or asking it to sign in by `method` first.
    async fn restart_agent(&mut self, thread: ThreadId, method: Option<String>, copilot: Option<CopilotAuth>) {
        if let Err(error) = self.close_agent_session(thread).await {
            tracing::warn!(%error, "could not close the agent's session");
        }
        let run = self.acp.get_mut(&thread).expect("caller checked");
        if let Some(handle) = run.handle.take() {
            handle.send(silt_acp::Command::Stop);
        }
        if copilot.is_some() {
            run.copilot = copilot;
        }
        let copilot = run.copilot.clone();
        let agent = run.info.id.clone();
        let load = self.earlier_session(thread, &agent);
        let mut start = match self.start_again(thread, load.as_ref().map(|(_, native)| native.clone())).await {
            Ok(start) => start,
            Err(error) => {
                let error = crate::protocol::error_chain(&error);
                let run = self.acp.get_mut(&thread).expect("caller checked");
                run.error = Some(error.clone());
                run.state = AgentState::Error;
                self.ask_ended_early(thread, format!("it couldn't start again: {error}")).await;
                self.agent_changed(thread).await;
                return;
            }
        };
        start.sign_in_first = method;
        self.next_token += 1;
        let token = self.next_token;
        let reach = self.acp.get(&thread).and_then(|run| run.sandbox.as_ref().map(|(reach, _, _)| reach.clone()));
        // The same sessions as before: the relays outlive the agent.
        let relayed = match &reach {
            Some(reach) => self.relayed_for(thread, reach).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.run = token;
        run.load = load;
        run.state = AgentState::Starting;
        run.queued.clear();
        let isolated = self.research.role(thread).isolated();
        let (folders, ports) = match run.sandbox.clone() {
            Some((_, run_token, workspace)) if !isolated => self.grants_for(thread, &run_token, &workspace),
            _ => Default::default(),
        };
        let run = self.acp.get_mut(&thread).expect("caller checked");
        run.folders = folders.clone();
        run.ports = ports.clone();
        let sandbox = run.sandbox.clone().map(|(reach, run_token, workspace)| super::AcpSandbox {
            copilot,
            reach: crate::folders::widened(reach, &folders, &ports),
            token: run_token,
            scratch: super::run_scratch(&self.data_dir, thread, token),
            workspace,
            thread: thread.to_string(),
            relayed,
            isolated,
        });
        let confined = super::Confined { sandbox, isolated };
        spawn_agent(self.events.clone(), thread, token, run.info.clone(), self.data_dir.clone(), start, confined);
        self.agent_changed(thread).await;
    }

    /// Restarts the agent in a sandbox with the folders (ADR 0102) and ports
    /// (ADR 0234) granted to it, at the end of a turn in which they changed,
    /// telling it what's now there once its session resumes. Answers whether
    /// it did.
    pub(super) async fn restart_for_folders(&mut self, thread: ThreadId) -> bool {
        let Some(run) = self.acp.get(&thread) else { return false };
        let Some((_, token, workspace)) = &run.sandbox else { return false };
        // The turn's end may have reached Silt as a hook first.
        let thread_id = thread.to_string();
        let asked = crate::folders::take_pending(&self.data_dir, &thread_id)
            | crate::folders::take_restart(&self.data_dir, &thread_id, 0);
        if !asked {
            return false;
        }
        let (now, ports) = self.grants_for(thread, token, workspace);
        let (added, removed) = crate::folders::difference(&run.folders, &now);
        if added.is_empty() && removed.is_empty() && ports == run.ports {
            return false;
        }
        let note = silt_agents::notice(&crate::folders::resume_note(&added, &removed, &run.ports, &ports));
        self.restart_agent(thread, None, None).await;
        if let Some(run) = self.acp.get_mut(&thread) {
            run.resume_note = Some(note);
        }
        true
    }

    /// Restarts the thread's agent, resuming its session, and tells it
    /// `note` once it's up, as for an MCP server added to it (ADR 0224).
    /// Answers whether it did.
    pub(crate) async fn restart_resuming(&mut self, thread: ThreadId, note: String) -> bool {
        if !self.acp.contains_key(&thread) {
            return false;
        }
        self.restart_agent(thread, None, None).await;
        if let Some(run) = self.acp.get_mut(&thread) {
            run.resume_note = Some(note);
        }
        true
    }

    /// Sends a prompt the agent refused for want of a sign-in, as it was:
    /// the log has it already.
    pub(super) fn resend(&mut self, thread: ThreadId) -> bool {
        let run = self.acp.get_mut(&thread).expect("caller checked");
        let Some((text, attachments)) = run.resend.take() else { return false };
        run.state = AgentState::Working;
        run.last_prompt = Some((text.clone(), attachments.clone()));
        send(run, silt_acp::Command::Prompt { text, attachments });
        true
    }
}

/// An account's sign-in, run without a thread (ADR 0230): the agent it
/// signs in, its account, and the sign-in itself, as a thread's card has it.
#[derive(Debug)]
pub(crate) struct AccountSignIn {
    agent: registry::AgentInfo,
    account: silt_workspace::AccountName,
    sign_in: SignIn,
}

/// `agy:acme` as the agent `agy` and the account `acme`.
fn account_named(account: &str) -> Result<(silt_workspace::AgentKey, silt_workspace::AccountName), CoreError> {
    let (agent, name) = account
        .split_once(':')
        .ok_or_else(|| CoreError::Invalid(format!("name the account as <agent>:<name>, not {account}")))?;
    let name = silt_workspace::AccountName::new(name).map_err(|error| CoreError::Invalid(error.to_string()))?;
    Ok((silt_workspace::AgentKey::new(agent), name))
}

/// Claude's adapter signs in through its CLI, whose sign-in Silt knows
/// before the adapter ever asks for one.
fn known_sign_in(agent_id: &str) -> Vec<SignInMethod> {
    if agent_id != registry::CLAUDE_AGENT {
        return Vec::new();
    }
    let whole_ui = SignInMethod {
        id: "claude-cli".into(),
        name: "Claude".into(),
        description: None,
        how: SignInHow::Terminal { args: vec!["--cli".into()], env: Vec::new() },
    };
    followable(agent_id, vec![whole_ui])
}

impl Core {
    /// The sign-in open for `account` (`agy:acme`), if one is.
    pub(crate) fn account_sign_in_view(&self, account: &silt_workspace::AgentKey) -> Option<SignInAsked> {
        let open = self.account_sign_ins.get(account.as_str())?;
        Some(open.sign_in.asked(&open.agent.id))
    }

    /// The registry agent an account of `key` signs in through, and the ways
    /// it can without a thread: in a terminal, as it last offered them here.
    fn account_sign_in_ways(
        &self,
        key: &silt_workspace::AgentKey,
    ) -> Result<(registry::AgentInfo, Vec<SignInMethod>), CoreError> {
        let candidates: Vec<registry::AgentInfo> =
            registry::all(&self.data_dir).into_iter().filter(|info| silt_workspace::agent_key(&info.id) == key.agent()).collect();
        let in_a_terminal = |methods: Vec<SignInMethod>| -> Vec<SignInMethod> {
            methods.into_iter().filter(|method| method.how != SignInHow::Agent).collect()
        };
        for info in &candidates {
            let methods = in_a_terminal(followable(&info.id, super::seen_sign_in(&self.data_dir, &info.id)));
            let methods = if methods.is_empty() { known_sign_in(&info.id) } else { methods };
            if !methods.is_empty() {
                return Ok((info.clone(), methods));
            }
        }
        let name = candidates.first().map_or_else(|| key.to_string(), |info| info.name.clone());
        Err(CoreError::Invalid(format!(
            "Silt hasn't seen how {name} signs in outside a thread yet; start it once on this account in a thread or a chat, where it asks"
        )))
    }

    /// Opens a sign-in for `account` (`agy:acme`): offers its ways, or runs
    /// `method`, or the only one.
    pub(crate) async fn account_sign_in(&mut self, account: &str, method: Option<&str>) -> Result<SignInAsked, CoreError> {
        let (key, name) = account_named(account)?;
        if !name.is_default() && self.accounts()?.get(&key, &name).is_none() {
            return Err(CoreError::Invalid(format!("there's no account {account}")));
        }
        if self.account_sign_ins.get(account).is_some_and(|open| open.sign_in.running.is_some()) {
            return Err(CoreError::Invalid("a sign-in is under way; cancel it first".into()));
        }
        let (info, methods) = self.account_sign_in_ways(&key)?;
        let chosen = match method {
            Some(method) => Some(
                methods
                    .iter()
                    .find(|offered| offered.id == method)
                    .cloned()
                    .ok_or_else(|| CoreError::Invalid(format!("{} lists no sign-in called {method}", info.name)))?,
            ),
            None if methods.len() == 1 => methods.first().cloned(),
            None => None,
        };
        let open = AccountSignIn {
            agent: info.clone(),
            account: name.clone(),
            sign_in: SignIn {
                methods,
                running: None,
                failed: None,
                sandboxed: false,
                asked_again: false,
                copilot_gateway: false,
            },
        };
        self.account_sign_ins.insert(account.to_owned(), open);
        if let Some(chosen) = chosen {
            let command =
                registry::command(&info, &self.data_dir).await.map_err(|error| CoreError::Invalid(error.to_string()))?;
            let LoginCommand { program, args, env } =
                program_for(&info.id, &chosen.how, &command).ok_or_else(|| CoreError::Invalid("it signs in by itself".into()))?;
            let account_env = self.account_env(&info.id, &name)?;
            let env: Vec<(String, String)> = registry::agent_environment(&info.id, &self.data_dir)
                .into_iter()
                .chain(command.env)
                .chain(env)
                .chain(account_env)
                .collect();
            self.next_token += 1;
            let token = self.next_token;
            let (events, told) = (self.events.clone(), account.to_owned());
            let report = move |event| {
                let _ = events.send(Event::AccountLogin { account: told.clone(), token, event });
            };
            let login = Login::start(&program, &args, &env, &self.data_dir, report)
                .map_err(|error| CoreError::Invalid(format!("could not run {program}: {error}")))?;
            let open = self.account_sign_ins.get_mut(account).expect("inserted above");
            open.sign_in.running = Some(Running {
                method: chosen.id,
                token,
                login: Some(login),
                output: Vec::new(),
                code_sent: false,
                typed_at: None,
                cancelled: false,
            });
        }
        Ok(self.account_sign_ins[account].sign_in.asked(&info.id))
    }

    /// Types a code from the sign-in's page into `account`'s sign-in.
    pub(crate) fn account_sign_in_code(&mut self, account: &str, code: &str) -> Result<&'static str, CoreError> {
        if code.trim().is_empty() || code.contains(['\n', '\r']) {
            return Err(CoreError::Invalid("paste the code on one line".into()));
        }
        let running = self.account_sign_ins.get_mut(account).and_then(|open| open.sign_in.running.as_mut());
        let Some(running) = running else {
            return Err(CoreError::Invalid("no sign-in is waiting for a code".into()));
        };
        let login = running.login.as_mut().ok_or_else(|| CoreError::Invalid("no sign-in is waiting for a code".into()))?;
        login.type_line(code).map_err(|error| CoreError::Invalid(format!("could not pass the code on: {error}")))?;
        running.code_sent = true;
        running.typed_at = Some(running.output.len());
        Ok("sent")
    }

    /// Cancels `account`'s sign-in, or closes its card when none runs.
    pub(crate) fn account_sign_in_cancel(&mut self, account: &str) -> Result<&'static str, CoreError> {
        let open = self.account_sign_ins.get_mut(account).ok_or_else(|| CoreError::Invalid("no sign-in is open".into()))?;
        match open
            .sign_in
            .running
            .as_mut()
            .and_then(|running| running.login.as_mut().map(|login| (login, &mut running.cancelled)))
        {
            Some((login, cancelled)) => {
                *cancelled = true;
                login.stop();
            }
            None => {
                self.account_sign_ins.remove(account);
            }
        }
        Ok("cancelled")
    }

    /// What an account's sign-in printed, or that it ended: signed in, the
    /// threads waiting on that account's sign-in start again.
    pub(crate) async fn account_login_event(&mut self, account: &str, token: u64, event: LoginEvent) {
        let Some(open) = self.account_sign_ins.get_mut(account) else { return };
        let name = open.agent.name.clone();
        let Some(running) = open.sign_in.running.as_mut().filter(|running| running.token == token) else { return };
        match event {
            LoginEvent::Output(chunk) => {
                running.took(chunk);
                if asks_to_store_in_plain_text(&open.agent.id, &running.output) {
                    decline_plain_text(running);
                    open.sign_in.running = None;
                    open.sign_in.failed = Some(NO_KEYCHAIN.into());
                }
            }
            LoginEvent::Exited { success: true } => {
                let open = self.account_sign_ins.remove(account).expect("checked above");
                let key = silt_workspace::agent_key(&open.agent.id);
                let waiting: Vec<ThreadId> = self
                    .acp
                    .iter()
                    .filter(|(_, run)| {
                        silt_workspace::agent_key(&run.info.id) == key && run.account == open.account && run.sign_in.is_some()
                    })
                    .map(|(thread, _)| *thread)
                    .collect();
                for thread in waiting {
                    self.signed_in_elsewhere(thread).await;
                }
            }
            LoginEvent::Exited { .. } => {
                let cancelled = running.cancelled;
                let last = LoginScreen::read(&running.output).tail.lines().last().map(str::to_owned);
                open.sign_in.running = None;
                if cancelled {
                    self.account_sign_ins.remove(account);
                } else {
                    open.sign_in.failed = Some(match last {
                        Some(last) => format!("the sign-in ended without signing {name} in: {last}"),
                        None => format!("the sign-in ended without signing {name} in"),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser_sign_in(method: &str, output: &[u8]) -> SignIn {
        SignIn {
            running: Some(Running {
                method: method.into(),
                token: 1,
                login: None,
                output: output.to_vec(),
                code_sent: false,
                typed_at: None,
                cancelled: false,
            }),
            ..SignIn::default()
        }
    }

    #[test]
    fn claude_accepts_a_browser_code_even_without_a_terminal_prompt() {
        let mut sign_in =
            browser_sign_in("claude-ai-login", b"https://claude.com/cai/oauth/authorize?code=true\r\nWaiting for browser");
        assert!(sign_in.asked("claude-acp").running.unwrap().asks_code);
        sign_in.running.as_mut().unwrap().output = b"Opening browser to sign in".to_vec();
        assert!(sign_in.asked("claude-acp").running.unwrap().asks_code);
        let running = sign_in.running.as_mut().unwrap();
        running.typed_at = Some(running.output.len());
        assert!(!sign_in.asked("claude-acp").running.unwrap().asks_code);
    }

    #[test]
    fn claude_signs_in_without_a_thread_through_its_cli_and_others_once_seen() {
        let ids: Vec<String> = known_sign_in(registry::CLAUDE_AGENT).into_iter().map(|method| method.id).collect();
        assert_eq!(ids, ["claude-ai-login", "console-login"]);
        assert!(known_sign_in(registry::ANTIGRAVITY_AGENT).is_empty());
        assert!(account_named("agy").is_err());
        assert_eq!(account_named("agy:acme").expect("named").1.as_str(), "acme");
    }

    #[test]
    fn only_agys_terminal_login_expects_a_pasted_google_code() {
        let output = b"https://accounts.google.com/o/oauth2/auth?state=x\r\nWaiting for browser";
        let mut sign_in = browser_sign_in("terminal-login", output);
        assert!(sign_in.asked(registry::ANTIGRAVITY_AGENT).running.unwrap().asks_code);
        assert!(!sign_in.asked("other").running.unwrap().asks_code);
        sign_in.running.as_mut().unwrap().code_sent = true;
        assert!(!sign_in.asked(registry::ANTIGRAVITY_AGENT).running.unwrap().asks_code);
        let personal = browser_sign_in("oauth-personal", output);
        assert!(!personal.asked(registry::ANTIGRAVITY_AGENT).running.unwrap().asks_code);
    }

    fn command() -> AgentCommand {
        AgentCommand { program: "npx".into(), args: vec!["-y".into(), "adapter@1".into()], env: vec![("A".into(), "1".into())] }
    }

    #[test]
    fn a_terminal_method_runs_the_agent_s_own_command_with_its_arguments() {
        let how = SignInHow::Terminal { args: vec!["--cli".into(), "auth".into(), "login".into()], env: vec![] };
        let login = program_for("claude-acp", &how, &command()).expect("a program");
        assert_eq!(login.program, "npx");
        assert_eq!(login.args, ["-y", "adapter@1", "--cli", "auth", "login"]);
    }

    #[test]
    fn claude_s_whole_terminal_ui_is_offered_as_its_sign_in_alone() {
        // As Claude's adapter 0.99.1 lists it once an expired sign-in is there.
        let ui = SignInMethod {
            id: "claude-login".into(),
            name: "Log in with Claude".into(),
            description: Some("Run `claude /login` in the terminal".into()),
            how: SignInHow::Terminal { args: vec!["--cli".into()], env: vec![] },
        };
        let offered = followable("claude-acp", vec![ui.clone()]);
        let ids: Vec<&str> = offered.iter().map(|method| method.id.as_str()).collect();
        assert_eq!(ids, ["claude-ai-login", "console-login"]);
        assert_eq!(
            offered[0].how,
            SignInHow::Terminal { args: ["--cli", "auth", "login", "--claudeai"].map(str::to_owned).to_vec(), env: vec![] }
        );
        assert_eq!(followable("other", vec![ui.clone()]), [ui], "another agent's methods are offered as it lists them");
    }

    #[test]
    fn claude_in_a_sandbox_signs_in_as_it_lists_saying_where() {
        let terminal =
            |args: &[&str]| SignInHow::Terminal { args: args.iter().map(|arg| (*arg).to_owned()).collect(), env: vec![] };
        let method = |id: &str, how: SignInHow| SignInMethod {
            id: id.into(),
            name: id.into(),
            description: Some("Use Claude subscription".into()),
            how,
        };
        let listed = vec![
            method("claude-ai-login", terminal(&["--cli", "auth", "login", "--claudeai"])),
            method("console-login", terminal(&["--cli", "auth", "login", "--console"])),
        ];
        let sandboxed = in_sandbox("claude-acp", listed.clone());
        assert_eq!(sandboxed[0].how, listed[0].how, "Claude Code's own sign-in, never a token for Silt");
        assert_eq!(sandboxed[0].description.as_deref(), Some("Use Claude subscription, signed in inside the sandbox"));
        assert_eq!(in_sandbox("github-copilot-cli", listed.clone()), listed);
    }

    #[test]
    fn a_sign_in_in_the_sandbox_goes_to_the_agent_s_own_folder() {
        let data = tempfile::tempdir().unwrap();
        let env = sandbox_env(data.path(), "claude-acp", None).unwrap();
        let folder = data.path().join("sandbox-sign-ins").join(silt_agents::claude::AGENT);
        assert_eq!(env, [("CLAUDE_CONFIG_DIR".to_owned(), folder.to_string_lossy().into_owned())]);
        assert!(folder.is_dir());
        assert!(sandbox_env(data.path(), "github-copilot-cli", None).unwrap().is_empty());
        let acme = sandbox_env(data.path(), "claude-acp", Some("acme")).unwrap();
        assert!(acme[0].1.ends_with("claude-code@acme"), "each account signs in for itself: {acme:?}");
    }

    #[test]
    fn copilot_device_login_keeps_the_registry_launcher_but_not_acp_or_other_tokens() {
        let command = AgentCommand {
            program: "npx".into(),
            args: vec!["-y".into(), "@github/copilot".into(), "--acp".into()],
            env: vec![("GH_TOKEN".into(), "unrelated".into()), ("COPILOT_HOME".into(), "/test".into())],
        };
        let login = copilot_device_login(command);
        assert_eq!(login.args, ["-y", "@github/copilot", "login", "--device-code"]);
        assert_eq!(login.env, [("COPILOT_HOME".into(), "/test".into())]);
    }

    #[test]
    fn copilot_s_login_uses_the_device_flow_which_works_from_anywhere() {
        let how = SignInHow::Program { program: "/opt/copilot".into(), args: vec!["login".into()], env: vec![] };
        let login = program_for("github-copilot-cli", &how, &command()).expect("a program");
        assert_eq!(
            (login.program.as_str(), login.args.as_slice()),
            ("/opt/copilot", ["login".to_owned(), "--device-code".to_owned()].as_slice())
        );
        let login = program_for("other", &how, &command()).expect("a program");
        assert_eq!(login.args, ["login"], "another agent's program runs as it lists it");
        assert_eq!(program_for("other", &SignInHow::Agent, &command()), None);
    }
}

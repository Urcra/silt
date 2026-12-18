mod access;
mod account;
mod admin;
mod artifact_check;
mod commands;
mod credential;
mod design;
mod desktop;
mod logs;
mod mcp;
mod mcp_server;
mod model;
mod plugin;
mod recording;
mod reference;
mod render;
mod sandbox;
mod theme;
mod thread;
mod update;
mod usage;
mod workspace;

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use exn::Exn;
use silt_daemon::protocol::{MrSide, Request, SearchFilters};
use silt_log::Hide;
use silt_proto::OrgChange;

#[derive(Debug, Parser)]
#[command(name = "silt", version = silt_update::VERSION, about = "Resume, fork and search your agent sessions")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run an agent CLI (claude, codex, qudiks, gemini, agy, opencode, copilot) with Silt
    /// recording the session and every file edit
    Run {
        agent: String,
        #[command(flatten)]
        run: AgentRun,
    },
    /// Start a chat: an agent CLI in a new folder of its own rather than a project, recorded as a private thread
    Chat {
        /// The agent CLI to run (claude, codex, qudiks, gemini, agy, opencode, copilot)
        #[arg(default_value = "claude")]
        agent: String,
        /// What the chat is about, naming its folder
        #[arg(long)]
        about: Option<String>,
        /// The workspace it's in, by id; the default workspace otherwise
        #[arg(long)]
        workspace: Option<String>,
        /// Arguments passed on to the agent, after `--`
        #[arg(last = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Start a Deep Research investigation producing a citation-verified report artifact
    Research {
        /// The research question to investigate
        #[arg(required = true)]
        question: Vec<String>,
        /// Investigation depth: quick, standard, or thorough
        #[arg(long, default_value = "standard")]
        effort: String,
        /// Start in a standalone chat rather than the current git repository
        #[arg(long)]
        chat: bool,
        /// Start parallel workers automatically without pausing to review the research plan
        #[arg(long)]
        skip_plan: bool,
        /// The workspace it's in, by id; the default workspace otherwise
        #[arg(long)]
        workspace: Option<String>,
    },
    /// Run Claude Code with Silt recording the session and every file edit
    Claude(AgentRun),
    /// Run Codex with Silt recording the session and every file edit
    Codex(AgentRun),
    /// Run Qudiks, the Codex fork for GitHub Copilot and local endpoints, with Silt recording the session and every file edit
    Qudiks(AgentRun),
    /// Run Gemini CLI with Silt recording the session and every file edit
    Gemini(AgentRun),
    /// Run Antigravity CLI with Silt recording the session and every file edit
    Agy(AgentRun),
    /// Run OpenCode with Silt recording the session and every file edit
    Opencode(AgentRun),
    /// Run GitHub Copilot CLI with Silt recording the session and every file edit
    Copilot(AgentRun),
    /// Start recording the most recent session of an agent in this directory
    Track {
        #[arg(long, default_value = "claude")]
        agent: String,
        /// Record this session rather than the most recent one
        #[arg(long, conflicts_with = "from_hook")]
        session: Option<String>,
        /// Record the session whose hook input is on stdin, and capture that
        /// hook; for a `SessionStart` hook in an environment that starts the
        /// agent itself, such as a cloud session
        #[arg(long)]
        from_hook: bool,
    },
    /// Import the agent sessions already on disk, each as a thread kept on this machine until sent
    Import {
        /// Only sessions that ran in or under these directories
        paths: Vec<PathBuf>,
        /// Only this agent's sessions
        #[arg(long)]
        agent: Option<String>,
    },
    /// Send imported threads to a server, redacted: some, a project's, or all
    Send {
        /// The threads to send
        #[arg(required_unless_present_any = ["project", "all"], conflicts_with_all = ["project", "all"])]
        threads: Vec<String>,
        /// All imported threads of this project, as `silt project` names it
        #[arg(long, conflicts_with = "all")]
        project: Option<String>,
        /// Every imported thread kept on this machine
        #[arg(long)]
        all: bool,
        /// Send them to this server rather than the default one
        #[arg(long)]
        server: Option<String>,
    },
    /// Continue a thread here: its code, its conversation and its agent session
    Resume {
        thread: String,
        #[command(flatten)]
        continued: Continue,
    },
    /// Fork a thread, yours or a teammate's, with its code and conversation
    Fork {
        thread: String,
        /// Only you see the fork, until a merge request offers it back
        #[arg(long)]
        private: bool,
        /// Fork from where this turn ended, as the thread's page numbers them
        #[arg(long)]
        turn: Option<usize>,
        #[command(flatten)]
        continued: Continue,
    },
    /// Bring a fork's source's newer code and conversation into the fork
    Pull {
        /// The fork; defaults to the thread checked out here
        thread: Option<String>,
    },
    /// Take a thread's files back to how a turn left them; later turns stay
    /// in its history, marked rewound
    Revert {
        /// The thread; defaults to the one checked out here
        thread: Option<String>,
        /// The turn to go back to, as the thread's page numbers them
        #[arg(long)]
        turn: usize,
    },
    /// Record a file over the record limit as it is now; its earlier
    /// versions stay unrecorded
    Record {
        /// The file, relative to here
        path: String,
        /// The thread; defaults to the one checked out here
        #[arg(long)]
        thread: Option<String>,
    },
    /// Upload a thread's large files that only this machine has, so another
    /// machine can resume it whole
    Handoff { thread: String },
    /// Merge requests from forks back to their source threads
    Mr {
        #[command(subcommand)]
        command: MrCommand,
    },
    /// Set who on the server sees this project's threads, or one thread's:
    /// `private`, `org`, or `team:<name>`
    Visibility {
        #[arg(value_parser = admin::parse_visibility)]
        visibility: silt_proto::Visibility,
        /// Set it for one thread (and its forks that have no setting of their own)
        #[arg(long)]
        thread: Option<String>,
    },
    /// Connect this machine to a Silt server
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
    /// Delete, restore, purge or share a thread, or add computer use to it
    Thread {
        #[command(subcommand)]
        command: ThreadCommand,
    },
    /// What you should hear about: merge requests, comments and mentions
    Inbox {
        /// Include notifications already read
        #[arg(long)]
        all: bool,
        #[command(subcommand)]
        command: Option<InboxCommand>,
    },
    /// Phones on your local network, with no server: answer agents and review from the sofa
    Lan {
        #[command(subcommand)]
        command: LanCommand,
    },
    /// The server's org: a server is one org, with its members, defaults
    /// and policy
    Org {
        #[command(subcommand)]
        command: OrgCommand,
    },
    /// The project (repository, or folder without git) here
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Local models this machine runs with llama.cpp, for Silt's own agent
    /// and for Claude Code
    Model {
        #[command(subcommand)]
        command: model::ModelCommand,
    },
    /// Workspaces: which projects belong together, the server their threads
    /// sync with, and the rules for agents started in them
    Workspace {
        #[command(subcommand)]
        command: workspace::WorkspaceCommand,
    },
    /// Silt's sandbox on this machine: whether it works, and how to fix what doesn't
    Access {
        #[command(subcommand)]
        command: access::AccessCommand,
    },
    /// Agent accounts: an agent signed in more than once, such as your own Antigravity and your employer's, each in a home of its own
    Account {
        #[command(subcommand)]
        command: account::AccountCommand,
    },
    /// Credentials Silt's gateway adds for a workspace's sandboxed agents, which never see them, and those handed to the agent, which holds them
    Credential {
        #[command(subcommand)]
        command: credential::CredentialCommand,
    },
    /// Plugins: what a workspace's sandboxed agents reach production and other systems through
    Plugin {
        #[command(subcommand)]
        command: plugin::PluginCommand,
    },
    /// MCP servers: tools agents in the workspaces you choose get under each server's own name, through Silt
    McpServer {
        #[command(subcommand)]
        command: mcp_server::McpServerCommand,
    },
    /// Plugin calls waiting for your approval
    Approvals {
        /// Answered and expired ones too
        #[arg(long)]
        all: bool,
        /// Only this thread's
        #[arg(long)]
        thread: Option<String>,
    },
    /// Approve a plugin call, after reading exactly what it runs; or reject it
    Approve {
        id: u64,
        #[arg(long)]
        reject: bool,
        /// Also let calls like it run without asking: for the rest of this `run`, the `thread` a while, or `always`, by a rule of yours; or, for a folder, make it the `workspace`'s own
        #[arg(long, value_parser = ["run", "thread", "always", "workspace"])]
        grant: Option<String>,
        /// How long a thread's grant lasts, in minutes
        #[arg(long, default_value_t = 60)]
        minutes: u32,
    },
    /// End a grant, so the calls it let through ask again
    Revoke { grant: u64 },
    /// Check chart palettes and text contrast, as artifacts' design guidance asks
    Design {
        #[command(subcommand)]
        command: design::DesignCommand,
    },
    /// Themes for Silt's UI: list, start, import from VS Code or Zed, and check them
    Theme {
        #[command(subcommand)]
        command: theme::ThemeCommand,
    },
    /// List recorded threads, or with --commit the threads and turns that
    /// made a commit
    Log {
        #[arg(long)]
        commit: Option<String>,
        /// Filter by label: key=value or key (repeatable, all must match)
        #[arg(long = "label", value_parser = silt_log::parse_label_filter)]
        labels: Vec<(String, Option<String>)>,
        /// Only threads active since YYYY-MM-DD or e.g. 7d
        #[arg(long, value_parser = commands::parse_date)]
        since: Option<i64>,
        /// Exclude settled threads
        #[arg(long)]
        unsettled: bool,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
    },
    /// Show a thread's conversation and the files each tool call changed
    Show { thread: String },
    /// Show token usage and estimated API-equivalent costs across agents, projects and models
    Usage {
        /// Window in days (e.g. 7, 30, 90, 24h) or "all"
        #[arg(long, default_value = "30")]
        days: String,
        /// Breakdown dimension to display
        #[arg(long, value_enum, default_value_t = usage::UsageBy::Models)]
        by: usage::UsageBy,
        /// Filter to a project name, repository id, or "chats"
        #[arg(long)]
        project: Option<String>,
        /// Filter to an agent (claude-code, codex, antigravity-cli, gemini-cli, opencode, copilot-cli, local)
        #[arg(long)]
        agent: Option<String>,
        /// Exclude subagent runs from totals and breakdowns
        #[arg(long)]
        no_subagents: bool,
        /// Print raw JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Show what a thread, or one of its turns, changed
    Diff {
        thread: String,
        /// Only the changes made in this turn (1-based)
        #[arg(long, conflicts_with = "base")]
        turn: Option<usize>,
        /// With --turn, the changes of every turn from it to this one
        #[arg(long, requires = "turn")]
        to_turn: Option<usize>,
        /// Diff from merge-base (with the fork's source), last-commit,
        /// last-turn or commit:<sha>; by default from the thread's start.
        /// Or against a branch as git has it now: main or branch:<name>
        #[arg(long)]
        base: Option<String>,
        /// Leave out what git itself rewrote in a tool call, as a checkout,
        /// pull, merge, rebase, reset or stash does; not against a branch
        #[arg(long)]
        hide_git: bool,
        /// Leave out the edits of other agents working in the same clone
        #[arg(long)]
        hide_others: bool,
    },
    /// Search conversations: your team's through the server when connected
    Search {
        /// Words to search for; optional when --label or another filter is given
        query: Vec<String>,
        /// Repository, as its normalized origin URL (github.com/org/repo)
        #[arg(long)]
        repo: Option<String>,
        /// The owning user
        #[arg(long)]
        author: Option<String>,
        /// active, idle or merged
        #[arg(long)]
        status: Option<silt_proto::ThreadStatus>,
        #[arg(long)]
        branch: Option<String>,
        /// Threads that changed this file, or anything under this directory
        #[arg(long)]
        file: Option<String>,
        /// Filter by label: key=value or key (repeatable, all must match)
        #[arg(long = "label")]
        labels: Vec<String>,
        /// YYYY-MM-DD, or a number of days ago such as 7d
        #[arg(long, value_parser = commands::parse_date)]
        since: Option<i64>,
        /// YYYY-MM-DD, or a number of days ago such as 7d
        #[arg(long, value_parser = commands::parse_date)]
        until: Option<i64>,
    },
    /// Open the web UI, in the desktop app when it's installed: threads, search, history, merge requests and comments
    Open {
        /// Print the address instead of opening the app or a browser
        #[arg(long)]
        no_browser: bool,
    },
    /// Threads and chat in the terminal: follow and answer agents without a browser
    Tui,
    /// A thread's full history as numbered entries, across compactions and forks
    History {
        thread: String,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long, default_value_t = 200)]
        limit: usize,
    },
    /// Comment on lines of a file or on a history entry of a thread
    Comment {
        thread: String,
        /// A file of the thread, with --lines
        #[arg(long, requires = "lines", conflicts_with = "entry")]
        file: Option<String>,
        /// A line or a range such as 10-14
        #[arg(long, value_parser = commands::parse_lines)]
        lines: Option<(usize, usize)>,
        /// A history entry, numbered as `silt history` shows them
        #[arg(long)]
        entry: Option<usize>,
        /// Number --lines as the file was at this diff base (start, last-turn,
        /// last-commit, merge-base, commit:<sha>), to comment on lines the
        /// thread deleted
        #[arg(long, requires = "lines")]
        base: Option<String>,
        /// Number --lines as `silt diff --hide-git` shows them
        #[arg(long, requires = "lines")]
        hide_git: bool,
        /// Number --lines as `silt diff --hide-others` shows them
        #[arg(long, requires = "lines")]
        hide_others: bool,
        /// Answer this comment, by its id as `silt comments` shows it
        #[arg(long, conflicts_with_all = ["file", "entry"])]
        reply: Option<String>,
        #[arg(required = true)]
        text: Vec<String>,
    },
    /// List a thread's comments, or resolve one
    Comments {
        thread: String,
        #[arg(long)]
        resolve: Option<String>,
        /// Also say where comments on code are at this diff base
        #[arg(long, conflicts_with = "resolve")]
        base: Option<String>,
        /// Number lines as `silt diff --hide-git` shows them
        #[arg(long, conflicts_with = "resolve")]
        hide_git: bool,
        /// Number lines as `silt diff --hide-others` shows them
        #[arg(long, conflicts_with = "resolve")]
        hide_others: bool,
    },
    /// Other threads changing a file or directory of this repository
    InFlight {
        #[arg(default_value = ".")]
        path: String,
    },
    /// Each line of a file with the thread, turn and prompt that wrote it:
    /// from the log when a thread here has the file, else from the commits'
    /// notes in refs/notes/silt
    Blame {
        file: String,
        /// Read only the notes, as a clone without Silt would
        #[arg(long)]
        notes: bool,
    },
    /// Run or administer a self-hosted sync server
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// Push what this machine recorded to the server once, in this process,
    /// as is done when no daemon runs
    Sync {
        /// One thread's family; defaults to every thread here
        thread: Option<String>,
        #[arg(long, required = true)]
        once: bool,
    },
    /// Update Silt: a build of a clone pulls its `main` and builds it again
    /// with `just update`, then restarts the daemon once no agent is mid-turn
    Update {
        /// Only say whether an update is out
        #[arg(long)]
        check: bool,
        #[command(subcommand)]
        step: Option<UpdateStep>,
    },
    /// Manage the background daemon
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Silt's own agent, which the daemon runs over ACP
    #[command(hide = true)]
    Agent {
        #[command(subcommand)]
        agent: AgentCommand,
    },
    /// Called by agent hooks; reads the hook input on stdin
    #[command(hide = true)]
    Hook {
        /// The agent whose hook format the input and output use
        #[arg(long)]
        agent: Option<String>,
        event: String,
    },
    /// Antigravity's status line for a remote conversation Silt starts:
    /// keeps the conversation's id and state from agy's JSON on stdin
    #[command(hide = true)]
    AgyStatus { file: PathBuf },
    /// Print the command-line reference in Markdown, for the docs site
    #[command(hide = true)]
    Reference,
    /// Serve Silt's history tools to an agent over MCP on stdio
    #[command(hide = true)]
    Mcp {
        #[arg(long, required_unless_present = "server")]
        thread: Option<String>,
        /// The checkout whose skills to offer; defaults to the current directory
        #[arg(long)]
        checkout: Option<PathBuf>,
        /// The run's token, which limits answers to its workspace
        #[arg(long)]
        token: Option<String>,
        /// A person watches the run in the web UI: offer the tools that show
        /// them images and artifacts
        #[arg(long)]
        ui: bool,
        /// Serve the computer tools instead, in this format: claude, openai,
        /// gemini, agnostic, qwen or qwen-pixels
        #[arg(long, value_name = "PROFILE")]
        computer: Option<silt_computer::Profile>,
        /// With --computer: the run may ask for the person's own desktop too
        #[arg(long, requires = "computer")]
        host: bool,
        /// Serve the tools of this MCP server set up with `silt mcp-server`
        /// instead, each call through Silt; needs the run's token
        #[arg(long, value_name = "NAME", conflicts_with_all = ["computer", "thread"])]
        server: Option<String>,
    },
    /// Serve the tools a page gave its question to the agent answering it
    #[command(hide = true)]
    SampleTools { file: PathBuf },
    /// Inside Silt's sandbox: relay ports to sockets outside, then run a program
    #[command(hide = true)]
    SandboxInit {
        /// `PORT=SOCKET`: the sandbox's own 127.0.0.1:PORT reaches SOCKET outside
        #[arg(long)]
        relay: Vec<String>,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<std::ffi::OsString>,
    },
    /// Run a program in Silt's sandbox, as the plan Silt wrote says
    #[command(hide = true)]
    SandboxRun {
        #[arg(long)]
        plan: PathBuf,
        /// Already in the sandbox's own network namespace
        #[arg(long)]
        in_network: bool,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        command: Vec<std::ffi::OsString>,
    },
}

/// The steps of an update the daemon starts, run on their own.
#[derive(Debug, Subcommand)]
enum UpdateStep {
    /// Update, writing only to the update's state and output, as the
    /// daemon runs it detached
    #[command(hide = true)]
    Run,
    /// Restart the daemon on the build just installed, once no agent is
    /// mid-turn
    #[command(hide = true)]
    Restart,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Run the daemon in the foreground
    Run,
    /// Start the daemon in the background if it isn't running
    Start,
    /// Stop the daemon
    Stop,
    /// Restart the daemon on this build: at once when no agent works in
    /// it, else once none does
    Restart {
        /// Only when an install replaced its program since it started, as
        /// `just install` and closing the desktop app ask
        #[arg(long)]
        if_replaced: bool,
        /// At once, ending the turns of the agents working in it; their
        /// threads keep what they recorded
        #[arg(long, conflicts_with = "if_replaced")]
        now: bool,
    },
    /// Show whether the daemon is running
    Status,
    /// Give back the space a store from an older Silt holds: compress its
    /// old chunks and shrink the file. The daemon does it once by itself.
    Compact,
    /// Evict the files the server has, least recently read first, until
    /// they fit the budget in storage.json. The daemon does it every few
    /// hours by itself.
    Evict,
    /// Show the daemon's log: its last run, as text to read
    Logs {
        /// How many of its last runs to show; 1, or 3 for a report
        #[arg(long)]
        runs: Option<usize>,
        /// The lines as stored, a JSON object each, for a program to read
        #[arg(long, conflicts_with_all = ["path", "report"])]
        json: bool,
        /// Print where the log's files are instead, oldest first
        #[arg(long, conflicts_with = "report")]
        path: bool,
        /// Write a report to attach to an issue instead: a zip of the last
        /// runs, with the home directory, the data dir and the user name
        /// replaced, in this directory
        #[arg(long)]
        report: bool,
    },
}

#[derive(Debug, Subcommand)]
enum MrCommand {
    /// Offer a fork's work to the thread it was forked from
    Create {
        /// The fork; defaults to the thread checked out here
        #[arg(long)]
        thread: Option<String>,
        #[arg(long)]
        title: Option<String>,
        /// Defaults to the changed files and the fork agent's last message
        #[arg(long)]
        summary: Option<String>,
    },
    /// List merge requests, all or those of one thread
    List { thread: Option<String> },
    /// Show a merge request: summary, conflict hints, diff and the fork's conversation
    Show {
        mr: String,
        /// Leave out what git itself rewrote in the fork's tool calls
        #[arg(long)]
        hide_git: bool,
        /// Leave out the edits of other agents working in the fork's clone
        #[arg(long)]
        hide_others: bool,
    },
    /// Merge it into its target (on the device working on the target)
    Approve {
        mr: String,
        /// Which side a binary file both sides changed keeps, as
        /// <path>=fork or <path>=target; once for each such file
        #[arg(long, value_name = "PATH=SIDE", value_parser = parse_keep)]
        keep: Vec<(String, MrSide)>,
    },
    /// Decline it; both threads carry on
    Decline {
        mr: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Keep it open and ask the fork for changes first
    RequestChanges {
        mr: String,
        #[arg(required = true)]
        reason: Vec<String>,
    },
    /// Write its change guide for reviewers, or without text ask the
    /// fork's agent running in the web UI to write it
    Guide { mr: String, text: Vec<String> },
}

#[derive(Debug, Subcommand)]
enum AuthCommand {
    /// Sign this machine in: by approving it in the browser, with a
    /// password (`--user`), or with a code from `silt server pair`
    Login {
        #[arg(long)]
        server: String,
        /// A pairing code from `silt server pair`
        #[arg(long, conflicts_with = "user")]
        code: Option<String>,
        /// Sign in as this local account, asking for its password
        #[arg(long)]
        user: Option<String>,
        /// Read the password from standard input
        #[arg(long, requires = "user")]
        password_stdin: bool,
        /// This device's name; defaults to the host name
        #[arg(long)]
        name: Option<String>,
        /// Only print the sign-in link
        #[arg(long)]
        no_browser: bool,
    },
    /// Sign this machine out of a server
    Logout {
        /// The server to sign out of; defaults to the first signed in to
        #[arg(long)]
        server: Option<String>,
    },
    /// Show which servers this machine syncs with
    Status,
}

#[derive(Debug, Subcommand)]
enum AgentCommand {
    /// Silt's own agent, on a model this machine runs through the daemon's gateway
    Local,
}

/// Serves `silt agent local` on stdin and stdout; its sessions go to
/// `SILT_LOCAL_HOME`, which the daemon sets, else the data dir's `local/`.
fn local_agent() -> Result<(), Exn<CliError>> {
    let home = std::env::var_os("SILT_LOCAL_HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| silt_daemon::paths::data_dir().join("local"), PathBuf::from);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| commands::fail(format!("could not start a runtime: {error}")))?;
    runtime
        .block_on(silt_local::serve(home, mcp::local_computer()))
        .map_err(|error| commands::fail(format!("the local agent stopped: {error}")))
}

#[derive(Debug, Subcommand)]
enum ThreadCommand {
    /// Start a new thread and its agent from a script or terminal
    New {
        /// Clone to start the thread in; defaults to the current directory unless --chat is set
        #[arg(long)]
        clone: Option<PathBuf>,
        /// Start a chat in a folder of its own rather than a clone
        #[arg(long, conflicts_with = "clone")]
        chat: bool,
        /// Agent id or short name (e.g. claude, agy, codex, copilot, gemini, local)
        #[arg(long)]
        agent: String,
        /// Agent setting as key=value (repeatable, e.g. --setting model=opus)
        #[arg(long = "setting", value_parser = thread::parse_setting)]
        settings: Vec<(String, String)>,
        /// Initial agent mode
        #[arg(long)]
        mode: Option<String>,
        /// Permissions preset: ask, auto, plan, or full
        #[arg(long, value_parser = thread::parse_preset)]
        preset: Option<silt_daemon::protocol::Preset>,
        /// Work in a managed isolated checkout (default)
        #[arg(long, conflicts_with = "here")]
        isolated: bool,
        /// Work in the clone itself instead of a managed checkout
        #[arg(long, conflicts_with = "isolated")]
        here: bool,
        /// Branch, tag, or commit for the new checkout to start from
        #[arg(long)]
        base: Option<String>,
        /// Visibility on the server: private or org
        #[arg(long, value_parser = thread::parse_visibility)]
        visibility: Option<silt_proto::Visibility>,
        /// Workspace id (for chats or disambiguation)
        #[arg(long)]
        workspace: Option<String>,
        /// Title to record for the thread immediately
        #[arg(long)]
        title: Option<String>,
        /// Label as key=value (repeatable, e.g. --label origin=nuc-triage)
        #[arg(long = "label", value_parser = silt_log::parse_label)]
        labels: Vec<(String, String)>,
        /// First prompt text to send once the agent is ready
        #[arg(long, conflicts_with = "prompt_file")]
        prompt: Option<String>,
        /// Read the first prompt from a file, or `-` for stdin
        #[arg(long, conflicts_with = "prompt")]
        prompt_file: Option<PathBuf>,
        /// Send the first prompt as Plan first
        #[arg(long)]
        plan: bool,
        /// Print only the new thread's id on stdout
        #[arg(long, conflicts_with = "json")]
        print_id: bool,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
        /// How long to wait for the agent to leave the starting state (e.g. 60s, 2m)
        #[arg(long, default_value = "60s", value_parser = thread::parse_duration)]
        start_timeout: std::time::Duration,
        /// Return immediately after spawning without waiting for initialization
        #[arg(long)]
        no_wait: bool,
    },
    /// Post a prompt into an open thread, restarting its agent if stopped
    Prompt {
        thread: String,
        /// Prompt text to send
        #[arg(long, conflicts_with = "file")]
        text: Option<String>,
        /// Read the prompt from a file, or `-` for stdin
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        /// Steer a mid-turn agent instead of queueing behind its current turn
        #[arg(long)]
        steer: bool,
        /// Send as Plan first
        #[arg(long)]
        plan: bool,
        /// Reopen a settled thread before sending; without this, settled threads are refused
        #[arg(long)]
        unsettle: bool,
        /// Agent id or short name to start if the thread has never run an ACP agent
        #[arg(long)]
        agent: Option<String>,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
    },
    /// Read a thread's agent and settled state, optionally waiting for a transition
    Status {
        thread: String,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
        /// Wait until the thread reaches this state: active, idle, working, waiting, stopped, settled, or terminal
        #[arg(long, value_parser = thread::WaitTarget::parse)]
        wait_until: Option<thread::WaitTarget>,
        /// Maximum time to wait with --wait-until (e.g. 2m, 30s)
        #[arg(long, default_value = "2m", value_parser = thread::parse_duration)]
        timeout: std::time::Duration,
    },
    /// Mark a thread as settled (done), or reopen it with --unsettle
    Settle {
        thread: String,
        /// Reopen a settled thread instead of settling it
        #[arg(long)]
        unsettle: bool,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
    },
    /// Set or remove key-value labels on a thread
    Label {
        thread: String,
        /// Labels to set as key=value
        #[arg(value_parser = silt_log::parse_label)]
        set: Vec<(String, String)>,
        /// Label keys to remove (repeatable)
        #[arg(long = "remove")]
        remove: Vec<String>,
        /// Emit machine-readable JSON on stdout
        #[arg(long)]
        json: bool,
    },
    /// Move a thread of yours to the trash, on every device
    Delete { thread: String },
    /// Bring a thread back from the trash
    Restore { thread: String },
    /// Remove a thread in the trash for good, keeping only what forks of it
    /// build on
    Purge { thread: String },
    /// Erase a Local only thread and its forks from this machine for good, with what agents kept of them
    Erase {
        thread: String,
        /// Erase it; without this, says what would go
        #[arg(long)]
        yes: bool,
    },
    /// List the threads in the trash
    Trash,
    /// Let someone edit a thread of yours with you, or stop it with --remove
    Share {
        thread: String,
        user: String,
        #[arg(long)]
        remove: bool,
    },
    /// Give a thread's agent the computer tools from its next start, or take them away with --remove
    Computer {
        thread: String,
        #[arg(long)]
        remove: bool,
    },
    /// Publish one version of a thread's artifact to its server, without the
    /// thread, and print its page's link
    Publish {
        thread: String,
        artifact: String,
        /// The version; the latest by default
        #[arg(long)]
        version: Option<u32>,
    },
    /// Make a read-only link to a thread of yours, for anyone holding it
    Link {
        thread: String,
        /// How long it works: 1, 7 or 30 days
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Show the thread as it is now, not as it goes on
        #[arg(long)]
        frozen: bool,
    },
}

#[derive(Debug, Subcommand)]
enum LanCommand {
    /// Let phones on this network (or Tailscale) reach this machine over HTTPS
    On {
        /// Which networks to listen for: both, lan or tailscale
        #[arg(long, value_parser = parse_lan_scope)]
        scope: Option<silt_daemon::lan::LanScope>,
    },
    /// Stop letting phones on this network reach this machine
    Off,
    /// Whether phones can reach this machine, where, and which are paired
    Status,
    /// Change which networks phones may use, or Tailscale device auto-allow
    Set {
        /// Which networks to accept: both, lan or tailscale
        #[arg(long, value_parser = parse_lan_scope)]
        scope: Option<silt_daemon::lan::LanScope>,
        /// Automatically allow personal devices on your own Tailscale account: on or off
        #[arg(long, value_parser = admin::parse_on_off)]
        tailscale_auto_allow: Option<bool>,
    },
    /// Show a code a phone pairs with, then allow or deny the phone here
    Pair {
        /// Let the phone send prompts too, not only answer permissions and review
        #[arg(long)]
        prompts: bool,
    },
    /// Sign a paired phone out
    Revoke {
        /// Its id, as `silt lan status` lists it
        phone: String,
    },
}

fn parse_lan_scope(raw: &str) -> Result<silt_daemon::lan::LanScope, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "both" => Ok(silt_daemon::lan::LanScope::Both),
        "lan" => Ok(silt_daemon::lan::LanScope::Lan),
        "tailscale" => Ok(silt_daemon::lan::LanScope::Tailscale),
        _ => Err("expected both, lan or tailscale".to_owned()),
    }
}

#[derive(Debug, Subcommand)]
enum InboxCommand {
    /// Mark notifications read
    Read {
        ids: Vec<i64>,
        /// Every unread notification
        #[arg(long)]
        all: bool,
    },
}

#[expect(clippy::large_enum_variant, reason = "parsed once, from the command line")]
#[derive(Debug, Subcommand)]
enum OrgCommand {
    /// Show the server's org: its members, projects and defaults
    Show,
    /// Name the org (admins); an empty name shows the server's address
    Name { name: String },
    /// What the org's projects default to: `private` or `org` (admins)
    Default {
        #[arg(value_parser = admin::parse_visibility)]
        visibility: silt_proto::Visibility,
    },
    /// Claim remote patterns, such as github.com/acme/*, for the org
    /// (admins): members' clones of a matching project are in the org's
    /// workspace, under its policy
    Claim {
        #[arg(required = true)]
        patterns: Vec<String>,
    },
    /// Stop claiming remote patterns (admins)
    Unclaim {
        #[arg(required = true)]
        patterns: Vec<String>,
    },
    /// Set what new threads in the org's workspace start with on members'
    /// machines, until a member changes it there (admins); `none` clears one
    Defaults {
        /// The agent, by its id, such as claude-acp
        #[arg(long)]
        agent: Option<String>,
        /// The preset: ask_for_everything, plan, ask_before_commands, auto or full_access
        #[arg(long)]
        preset: Option<String>,
        /// The preset chats start with
        #[arg(long)]
        chats_preset: Option<String>,
        /// The design system artifacts are styled with
        #[arg(long)]
        design_system: Option<String>,
    },
    /// List the org's members, their machines and the policy each runs,
    /// its invites and former members (admins)
    Members,
    /// Print a link that makes an account in the org and signs it in (admins)
    Invite {
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// The account it makes is an admin
        #[arg(long)]
        admin: bool,
    },
    /// Remove a member: their devices and browsers are signed out, and their
    /// machines free the org's workspace (admins)
    Remove { user: String },
    /// Leave the org: its policy stops applying on this machine at once, even
    /// offline, and its workspace becomes your own; the server hears of it
    /// when this machine next reaches it
    Leave {
        /// The server whose org to leave; the default server's otherwise
        #[arg(long)]
        server: Option<String>,
    },
    /// Show or set what reaches the server beyond the org's policy (admins);
    /// lowering it moves what's above it to the trash, once you agree
    Sync {
        #[command(flatten)]
        change: SyncFlags,
        /// Lower it without asking, whatever goes to the trash
        #[arg(long)]
        yes: bool,
    },
    /// Set the org's policy for agents started on members' machines
    /// (admins); rules not given restrict nothing
    Policy {
        /// The agents allowed, comma-separated (claude, codex, qudiks, copilot, gemini, agy, opencode)
        #[arg(long)]
        agents: Option<String>,
        /// Refuse the agents of a machine's agents.json
        #[arg(long)]
        no_custom_agents: bool,
        /// The most an agent may do without asking: ask_for_everything, plan, ask_before_commands, auto or full_access
        #[arg(long)]
        max_preset: Option<String>,
        /// The most an agent in Silt's sandbox may do without asking; `--max-preset` when not given
        #[arg(long)]
        max_preset_sandboxed: Option<String>,
        /// Agents run only with their own sandbox on
        #[arg(long)]
        sandbox: bool,
        /// Agents run in Silt's own sandbox, and don't start on a machine that can't make one
        #[arg(long)]
        silt_sandbox: bool,
        /// What makes Silt's sandbox on members' machines: bubblewrap (the only one so far)
        #[arg(long, value_parser = workspace::parse_backend)]
        backend: Option<silt_workspace::Backend>,
        /// The sandbox also keeps agents out of Silt's data and other workspaces' folders
        #[arg(long = "hide-other-workspaces", alias = "isolated")]
        isolated: bool,
        /// Projects keep this server: no other, and not one machine only
        #[arg(long)]
        home_locked: bool,
        /// The page connectors its projects' pages may call, comma-separated
        #[arg(long)]
        connectors: Option<String>,
        /// Where members' dictation in its projects may go: local, elevenlabs, or both comma-separated
        #[arg(long, value_parser = workspace::parse_dictation)]
        dictation: Option<workspace::Dictation>,
        /// The most network its sandboxes get: none, gateway, full or host
        #[arg(long)]
        network: Option<String>,
        /// The most devices its sandboxes get: none, relayed, named or all_usb
        #[arg(long)]
        devices: Option<String>,
        /// What members may never hand a sandbox, comma-separated: ranges, ports, paths, gpu, docker, ssh_agent, handed
        #[arg(long)]
        refuse: Option<String>,
        /// A credential each member is expected to hand the agent, as `<name>=<what it is and where to get it>`; give it again for each. The secret is never in the policy
        #[arg(long)]
        expect_handed: Vec<String>,
        /// Agents' own sandboxes may not run inside Silt's
        #[arg(long)]
        no_nested: bool,
        /// The folders agents may ask for, comma-separated, each `root:allow|ask|never`, with `:rw` where writing may be given; members' own rules only tighten these
        #[arg(long)]
        ask_folders: Option<String>,
        /// The ports on a machine's localhost agents may ask to reach, comma-separated, each `port:allow|ask|never`, or `local-servers:allow|ask|never`; members' own rules only tighten these
        #[arg(long)]
        ask_ports: Option<String>,
        /// A plugin the org installs and keeps on in its workspaces, as `<id>=<git-url>#<commit>`; give it again for each
        #[arg(long)]
        plugin_install: Vec<String>,
        /// The only plugins that may be on, comma-separated: an id, `publisher:<name>` or `git:<url>`
        #[arg(long)]
        plugin_allow: Option<String>,
        /// The one version a plugin may run at, as `<id>=<version>`; give it again for each
        #[arg(long)]
        plugin_pin: Vec<String>,
        /// An org's rule on a plugin's action, as `<id>:<action>[:<field>=<pattern>]=ask|never`; give it again for each
        #[arg(long)]
        plugin_rule: Vec<String>,
        /// No plugin call may have an effect Silt can't check, such as TCP, SSH or a local MCP server's
        #[arg(long)]
        refuse_opaque: bool,
        /// No plugin may widen an agent's sandbox, as Folders does
        #[arg(long)]
        refuse_reach: bool,
        /// The most computer use members may turn on: off, virtual (a sandboxed desktop per thread) or host (their own desktop too)
        #[arg(long, value_parser = workspace::parse_computer)]
        computer: Option<silt_workspace::Computer>,
        /// The computer-use format agents get on members' machines: auto, claude, openai, gemini or agnostic
        #[arg(long)]
        computer_profile: Option<String>,
        /// Members may not let agent CLIs use their own computer use
        #[arg(long)]
        refuse_computer_builtin: bool,
        /// Screenshots always stay on the machine that took them
        #[arg(long)]
        refuse_screenshot_sync: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ProjectCommand {
    /// Name the project here and say what its new threads start with;
    /// an empty value clears a setting
    Set {
        #[arg(long)]
        name: Option<String>,
        /// The agent's registry id, such as claude-acp
        #[arg(long)]
        agent: Option<String>,
        /// ask_before_commands, ask_for_everything, auto or full_access
        #[arg(long)]
        preset: Option<String>,
        /// Git notes on its threads' commits: off, local, or push to origin too
        #[arg(long)]
        git_notes: Option<silt_proto::GitNotes>,
        /// Whether the server comments on its threads' pull requests: on or off
        #[arg(long, value_parser = admin::parse_on_off)]
        forge_comments: Option<bool>,
    },
    /// Choose where the project here syncs its new threads: a server this
    /// machine is signed in to, or `local` to keep them on this machine.
    /// Threads kept here move to the server chosen.
    Home { home: String },
}

#[derive(Debug, Subcommand)]
enum ServerCommand {
    /// Write the server's config and create its first admin
    Init {
        /// Server data directory; defaults to `server` in the Silt data directory
        #[arg(long)]
        data: Option<PathBuf>,
        /// Address to listen on
        #[arg(long)]
        listen: Option<String>,
        /// The URL people and devices reach the server at, such as https://silt.example.com
        #[arg(long)]
        public_url: Option<String>,
        /// The first admin's user name
        #[arg(long, default_value = "admin")]
        admin: String,
        /// Read the admin's password from standard input instead of generating one
        #[arg(long)]
        password_stdin: bool,
        /// Also write a systemd unit for the server to this path
        #[arg(long)]
        systemd: Option<PathBuf>,
        /// The system user the unit runs the server as
        #[arg(long, default_value = "silt")]
        service_user: String,
        /// Replace an existing config
        #[arg(long)]
        force: bool,
        /// Take members' whole threads, with their agent status, rather than
        /// only the org's policy; `silt server sync` changes it later
        #[arg(long)]
        take_threads: bool,
    },
    /// Serve the sync API and the sign-in pages
    Run {
        /// Address to listen on; overrides `listen` in server.toml
        #[arg(long)]
        listen: Option<String>,
        /// Server data directory; defaults to `server` in the Silt data directory
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// Print a one-time code a device uses with `silt auth login --code`
    Pair {
        #[arg(long)]
        data: Option<PathBuf>,
        /// The user the device will belong to; created if missing
        #[arg(long, default_value = "owner")]
        user: String,
    },
    /// Manage local accounts
    User {
        #[arg(long, global = true)]
        data: Option<PathBuf>,
        #[command(subcommand)]
        command: UserCommand,
    },
    /// Copy the server's data to a new directory; safe while it runs
    Backup {
        dest: PathBuf,
        #[arg(long)]
        data: Option<PathBuf>,
    },
    /// Put a backup in place as the server's data; stop the server first
    Restore {
        backup: PathBuf,
        #[arg(long)]
        data: Option<PathBuf>,
        /// Replace the data that is there
        #[arg(long)]
        replace: bool,
    },
    /// Print a sign-up link for one person
    Invite {
        #[arg(long)]
        data: Option<PathBuf>,
        #[arg(long, default_value_t = 7)]
        days: u32,
    },
    /// Show or set what reaches the server beyond its org's policy, on its
    /// host; lowering it moves what's above it to the trash
    Sync {
        #[arg(long)]
        data: Option<PathBuf>,
        #[command(flatten)]
        change: SyncFlags,
    },
}

/// What reaches a server (ADR 0172), each `on` or `off`; one not given stays.
#[derive(Debug, clap::Args)]
struct SyncFlags {
    /// Members' whole threads: their files, transcripts, artifacts, merge requests and comments
    #[arg(long, value_parser = admin::parse_on_off)]
    threads: Option<bool>,
    /// With threads, those of projects the org doesn't claim
    #[arg(long, value_parser = admin::parse_on_off)]
    unclaimed: Option<bool>,
    /// Machines' reports of their agents, and the notifications they bring
    #[arg(long, value_parser = admin::parse_on_off)]
    agent_status: Option<bool>,
    /// Admins see when each member's machine last reached the server
    #[arg(long, value_parser = admin::parse_on_off)]
    last_seen: Option<bool>,
    /// Artifact versions members publish on purpose, without their threads
    #[arg(long, value_parser = admin::parse_on_off)]
    artifacts: Option<bool>,
}

impl SyncFlags {
    fn over(&self, sync: silt_proto::OrgSync) -> silt_proto::OrgSync {
        silt_proto::OrgSync {
            threads: self.threads.unwrap_or(sync.threads),
            unclaimed: self.unclaimed.unwrap_or(sync.unclaimed),
            agent_status: self.agent_status.unwrap_or(sync.agent_status),
            last_seen: self.last_seen.unwrap_or(sync.last_seen),
            artifacts: self.artifacts.unwrap_or(sync.artifacts),
        }
    }

    fn any(&self) -> bool {
        self.threads.is_some()
            || self.unclaimed.is_some()
            || self.agent_status.is_some()
            || self.last_seen.is_some()
            || self.artifacts.is_some()
    }
}

#[derive(Debug, Subcommand)]
enum UserCommand {
    /// Add a local account; prints a generated password unless one is given
    Add {
        name: String,
        #[arg(long)]
        admin: bool,
        #[arg(long)]
        password_stdin: bool,
    },
    List,
    /// Set a user's password
    Passwd {
        name: String,
        #[arg(long)]
        password_stdin: bool,
    },
    /// Make a user a server admin, or `--revoke` it
    Admin {
        name: String,
        #[arg(long)]
        revoke: bool,
    },
    /// Stop a user signing in and sign them out everywhere, or `--enable` them again
    Disable {
        name: String,
        #[arg(long)]
        enable: bool,
    },
    /// Sign a user out of every device and browser, such as after a lost laptop
    SignOut {
        name: String,
    },
}

#[derive(Debug, clap::Args)]
struct AgentRun {
    /// Work in a managed checkout instead of the current one
    #[arg(long)]
    isolated: bool,
    /// Give the new thread computer use, when its workspace's rules allow it
    #[arg(long)]
    computer: bool,
    /// Run on this account of the agent, such as `acme`; the workspace's default when unset
    #[arg(long)]
    account: Option<String>,
    /// Arguments passed on to the agent
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Debug, clap::Args)]
struct Continue {
    /// Use this clone instead of a managed checkout (needs a clean tree)
    #[arg(long)]
    here: bool,
    /// Continue with another agent: its own session translated from the
    /// conversation, or a new one primed with it
    #[arg(long)]
    agent: Option<String>,
    /// Arguments passed on to the agent
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    args: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct CliError(pub String);

fn main() -> std::process::ExitCode {
    silt_os::login_path::adopt();
    silt_os::memory::configure();
    silt_os::raise_open_files();
    // Windows gives a main thread 1 MiB, which a debug build's commands
    // outgrow, as futures run with `block_on` live on the caller's stack.
    let main = std::thread::Builder::new().name("silt".into()).stack_size(MAIN_STACK).spawn(run);
    let outcome = match main {
        Ok(main) => main.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        Err(error) => Err(commands::fail(format!("cannot start Silt's thread: {error}"))),
    };
    match outcome {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            if let Some(coded) = find_coded(&error) {
                if !coded.silent {
                    eprintln!("silt: {}", render::safe(&coded.message));
                }
                return std::process::ExitCode::from(coded.code);
            }
            eprintln!("silt: {}", render::safe(&explain(&error)));
            std::process::ExitCode::FAILURE
        }
    }
}

fn find_coded(error: &Exn<CliError>) -> Option<&thread::CodedError> {
    let mut frame = error.frame();
    loop {
        if let Some(coded) = frame.error().downcast_ref::<thread::CodedError>() {
            return Some(coded);
        }
        frame = frame.children().first()?;
    }
}

const MAIN_STACK: usize = 8 << 20;

/// The error and what caused it, outermost first, as one line for people:
/// no source locations, which are for Silt's developers.
pub(crate) fn explain(error: &Exn<CliError>) -> String {
    let mut causes: Vec<String> = Vec::new();
    let mut frame = error.frame();
    loop {
        causes.push(frame.error().to_string());
        match frame.children().first() {
            Some(child) => frame = child,
            None => break,
        }
    }
    let mut source = frame.error().source();
    while let Some(cause) = source {
        causes.push(cause.to_string());
        source = cause.source();
    }
    causes.dedup();
    causes.join(": ")
}

fn run() -> Result<(), Exn<CliError>> {
    let cli = Cli::parse();
    if cfg!(windows)
        && !matches!(cli.command, Command::Open { .. })
        && let Ok(cwd) = std::env::current_dir()
    {
        desktop::refuse_wsl_folder(&cwd).map_err(commands::fail)?;
    }
    match cli.command {
        Command::Run { agent, run } => commands::run_agent(&agent, run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Chat { agent, about, workspace, args } => commands::chat(&agent, about.as_deref(), workspace.as_deref(), &args),
        Command::Research { question, effort, chat, skip_plan, workspace } => {
            commands::research(&question, &effort, chat, skip_plan, workspace)
        }
        Command::Workspace { command } => workspace::run(command),
        Command::Account { command } => account::run(command),
        Command::Credential { command } => credential::run(command),
        Command::Plugin { command } => plugin::run(command),
        Command::McpServer { command } => mcp_server::run(command),
        Command::Approvals { all, thread } => plugin::list(all, thread),
        Command::Approve { id, reject, grant, minutes } => plugin::answer(id, reject, grant.as_deref(), minutes),
        Command::Revoke { grant } => plugin::revoke(grant),
        Command::Access { command } => access::run(command),
        Command::Design { command } => design::run(command),
        Command::Theme { command } => theme::run(command),
        Command::Model { command } => model::run(command),
        Command::Claude(run) => commands::run_agent("claude", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Codex(run) => commands::run_agent("codex", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Qudiks(run) => commands::run_agent("qudiks", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Gemini(run) => commands::run_agent("gemini", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Agy(run) => commands::run_agent("agy", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Opencode(run) => commands::run_agent("opencode", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Copilot(run) => commands::run_agent("copilot", run.isolated, run.computer, run.account.as_deref(), &run.args),
        Command::Track { agent, session, from_hook } => {
            if from_hook {
                // A failed hook must not stop the agent's session.
                if let Err(error) = commands::track_from_hook(&agent) {
                    eprintln!("silt: could not record this session: {}", render::safe(&explain(&error)));
                }
                Ok(())
            } else {
                commands::track(&agent, session.as_deref())
            }
        }
        Command::Import { paths, agent } => commands::import(&paths, agent.as_deref()),
        Command::Send { threads, project, all: _, server } => commands::send(threads, project, server),
        Command::Resume { thread, continued } => {
            commands::resume(&thread, continued.here, continued.agent.as_deref(), &continued.args)
        }
        Command::Fork { thread, private, turn, continued } => {
            commands::fork(&thread, private, turn, continued.here, continued.agent.as_deref(), &continued.args)
        }
        Command::Pull { thread } => commands::pull(thread),
        Command::Revert { thread, turn } => commands::revert(thread, turn),
        Command::Record { path, thread } => commands::record(thread, path),
        Command::Handoff { thread } => commands::handoff(&thread),
        Command::Mr { command } => match command {
            MrCommand::Create { thread, title, summary } => commands::mr_create(thread, title, summary),
            MrCommand::List { thread } => commands::mr_list(thread),
            MrCommand::Show { mr, hide_git, hide_others } => commands::mr_show(&mr, Hide { git: hide_git, others: hide_others }),
            MrCommand::Approve { mr, keep } => commands::mr_approve(&mr, keep.into_iter().collect()),
            MrCommand::Decline { mr, reason } => commands::mr_decline(&mr, reason),
            MrCommand::RequestChanges { mr, reason } => commands::mr_request_changes(&mr, &reason.join(" ")),
            MrCommand::Guide { mr, text } => commands::mr_guide(&mr, (!text.is_empty()).then(|| text.join(" "))),
        },
        Command::Visibility { visibility, thread } => commands::visibility(visibility, thread),
        Command::Auth { command } => match command {
            AuthCommand::Login { server, code, user, password_stdin, name, no_browser } => {
                admin::auth_login(admin::LoginOptions { server, code, user, password_stdin, name, no_browser })
            }
            AuthCommand::Logout { server } => admin::auth_logout(server),
            AuthCommand::Status => commands::auth_status(),
        },
        Command::Thread { command } => match command {
            ThreadCommand::New {
                clone,
                chat,
                agent,
                settings,
                mode,
                preset,
                isolated: _,
                here,
                base,
                visibility,
                workspace,
                title,
                labels,
                prompt,
                prompt_file,
                plan,
                print_id,
                json,
                start_timeout,
                no_wait,
            } => thread::new(thread::NewThread {
                clone,
                chat,
                agent,
                settings,
                mode,
                preset,
                here,
                base,
                visibility,
                workspace,
                title,
                labels,
                prompt,
                prompt_file,
                plan,
                print_id,
                json,
                start_timeout,
                no_wait,
            }),
            ThreadCommand::Prompt { thread, text, file, steer, plan, unsettle, agent, json } => {
                thread::prompt(thread::PromptThread { thread, text, file, steer, plan, unsettle, agent, json })
            }
            ThreadCommand::Status { thread, json, wait_until, timeout } => thread::status(thread, json, wait_until, timeout),
            ThreadCommand::Settle { thread, unsettle, json } => thread::settle(thread, unsettle, json),
            ThreadCommand::Label { thread, set, remove, json } => thread::label(thread, set, remove, json),
            ThreadCommand::Delete { thread } => commands::thread_change(Request::ThreadDelete { thread }),
            ThreadCommand::Restore { thread } => commands::thread_change(Request::ThreadRestore { thread }),
            ThreadCommand::Purge { thread } => commands::thread_change(Request::ThreadPurge { thread }),
            ThreadCommand::Erase { thread, yes } => commands::thread_erase(thread, yes),
            ThreadCommand::Trash => commands::trash(),
            ThreadCommand::Share { thread, user, remove } => {
                commands::thread_change(Request::ThreadShare { thread, user, remove })
            }
            ThreadCommand::Computer { thread, remove } => {
                commands::thread_change(Request::AgentComputer { thread, added: !remove })
            }
            ThreadCommand::Link { thread, days, frozen } => commands::thread_link(thread, days, frozen),
            ThreadCommand::Publish { thread, artifact, version } => commands::publish_artifact(thread, artifact, version),
        },
        Command::Inbox { all, command } => match command {
            None => commands::inbox(all),
            Some(InboxCommand::Read { ids, all }) => commands::inbox_read(ids, all),
        },
        Command::Lan { command } => match command {
            LanCommand::On { scope } => commands::lan_turn(true, scope),
            LanCommand::Off => commands::lan_turn(false, None),
            LanCommand::Status => commands::lan_status(),
            LanCommand::Set { scope, tailscale_auto_allow } => commands::lan_set(scope, tailscale_auto_allow),
            LanCommand::Pair { prompts } => commands::lan_pair(prompts),
            LanCommand::Revoke { phone } => commands::lan_revoke(&phone),
        },
        Command::Org { command } => match command {
            OrgCommand::Show => admin::org(),
            OrgCommand::Claim { patterns } => admin::org_claims(patterns, true),
            OrgCommand::Unclaim { patterns } => admin::org_claims(patterns, false),
            OrgCommand::Members => admin::org_members(),
            OrgCommand::Defaults { agent, preset, chats_preset, design_system } => {
                admin::org_defaults(agent, preset, chats_preset, design_system)
            }
            OrgCommand::Invite { days, admin } => admin::org_people(silt_proto::PeopleChange::Invite { days, admin }),
            OrgCommand::Remove { user } => admin::org_people(silt_proto::PeopleChange::Remove { user }),
            OrgCommand::Leave { server } => admin::org_leave(server),
            OrgCommand::Sync { change, yes } => admin::org_sync(change.any().then_some(|sync| change.over(sync)), yes),
            OrgCommand::Name { name } => admin::org_change(OrgChange::Name { name }),
            OrgCommand::Default { visibility } => admin::org_change(OrgChange::DefaultVisibility { visibility }),
            OrgCommand::Policy {
                agents,
                no_custom_agents,
                max_preset,
                max_preset_sandboxed,
                sandbox,
                silt_sandbox,
                backend,
                isolated,
                home_locked,
                connectors,
                dictation,
                network,
                devices,
                refuse,
                expect_handed,
                no_nested,
                ask_folders,
                ask_ports,
                plugin_install,
                plugin_allow,
                plugin_pin,
                plugin_rule,
                refuse_opaque,
                refuse_reach,
                computer,
                computer_profile,
                refuse_computer_builtin,
                refuse_screenshot_sync,
            } => {
                let folders = workspace::folder_rules(ask_folders.as_deref())?;
                let port_rules = workspace::port_rules(ask_ports.as_deref())?;
                let plugins = plugin::org_policy(
                    &plugin_install,
                    plugin_allow.as_deref(),
                    &plugin_pin,
                    &plugin_rule,
                    refuse_opaque,
                    refuse_reach,
                )?;
                let reach = workspace::parse_reach(network.as_deref(), devices.as_deref(), refuse.as_deref())?;
                let preset =
                    |name: Option<String>| match name.as_deref().map(|name| silt_workspace::Preset::parse(name).ok_or(name)) {
                        Some(Err(name)) => Err(commands::fail(format!("no preset {name}"))),
                        Some(Ok(preset)) => Ok(Some(preset)),
                        None => Ok(None),
                    };
                let max_preset = preset(max_preset)?;
                let max_preset_sandboxed = preset(max_preset_sandboxed)?;
                let policy = silt_workspace::Policy {
                    agents: agents.map(|list| {
                        list.split(',').map(str::trim).filter(|key| !key.is_empty()).map(silt_workspace::AgentKey::new).collect()
                    }),
                    custom_agents: no_custom_agents.then_some(false),
                    max_preset,
                    max_preset_sandboxed,
                    sandbox,
                    silt_sandbox,
                    backend,
                    isolated,
                    home_locked,
                    connectors: connectors
                        .map(|list| list.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned).collect()),
                    dictation: dictation.and_then(|workspace::Dictation(engines)| engines),
                    network: reach.network,
                    devices: reach.devices,
                    refuse: reach.refuse,
                    expect_handed: workspace::parse_expected(&expect_handed)?,
                    no_nested,
                    folders,
                    port_rules,
                    plugins,
                    max_computer: computer,
                    computer_profile: computer_profile.as_deref().map(workspace::parse_computer_profile).transpose()?.flatten(),
                    refuse_computer_builtin,
                    refuse_screenshot_sync,
                    // A Local only workspace has no server, so no org's policy reaches it.
                    ..silt_workspace::Policy::default()
                };
                admin::org_change(OrgChange::Policy { policy: Box::new(policy) })
            }
        },
        Command::Project { command: ProjectCommand::Home { home } } => {
            admin::project_here().and_then(|repo| commands::project_home(repo, home))
        }
        Command::Project { command: ProjectCommand::Set { name, agent, preset, git_notes, forge_comments } } => {
            admin::server_project_here().and_then(|repo| {
                admin::project_settings(
                    &repo,
                    OrgChange::ProjectSettings {
                        repo: repo.clone(),
                        name,
                        default_agent: agent,
                        default_preset: preset,
                        git_notes,
                        forge_comments,
                    },
                )
            })
        }
        Command::Log { commit: None, labels, since, unsettled, json } => commands::log(&labels, since, unsettled, json),
        Command::Log { commit: Some(commit), .. } => commands::find_commit(&commit),
        Command::Show { thread } => commands::show(&thread),
        Command::Usage { days, by, project, agent, no_subagents, json } => {
            usage::run(usage::UsageArgs { days, by, project, agent, no_subagents, json })
        }
        Command::Diff { thread, turn, to_turn, base, hide_git, hide_others } => {
            commands::diff(&thread, turn, to_turn, base, Hide { git: hide_git, others: hide_others })
        }
        Command::Search { query, repo, author, status, branch, file, labels, since, until } => {
            let filters = SearchFilters { repo, author, status, branch, file, since, until, labels };
            let text = query.join(" ");
            if text.trim().is_empty() && filters.is_empty() {
                return Err(commands::fail("give a search query or at least one filter (e.g. --label)"));
            }
            commands::search(&text, filters)
        }
        Command::InFlight { path } => commands::in_flight(&path),
        Command::Blame { file, notes } => commands::blame(&file, notes),
        Command::History { thread, offset, limit } => commands::history(&thread, offset, limit),
        Command::Open { no_browser } => commands::open(no_browser),
        Command::Tui => commands::tui(),
        Command::Comment { thread, file, lines, entry, base: _, hide_git: _, hide_others: _, reply: Some(comment), text }
            if file.is_none() && lines.is_none() && entry.is_none() =>
        {
            commands::reply(&thread, &comment, &text.join(" "))
        }
        Command::Comment { thread, file, lines, entry, base, hide_git, hide_others, reply: _, text } => {
            let hide = Hide { git: hide_git, others: hide_others };
            commands::comment(&thread, file, lines, entry, (base, hide), &text.join(" "))
        }
        Command::Comments { thread, resolve, base, hide_git, hide_others } => {
            commands::comments(&thread, resolve.as_deref(), base, Hide { git: hide_git, others: hide_others })
        }
        Command::Server { command } => match command {
            ServerCommand::Init {
                data,
                listen,
                public_url,
                admin,
                password_stdin,
                systemd,
                service_user,
                force,
                take_threads,
            } => admin::server_init(admin::InitOptions {
                data,
                listen,
                public_url,
                admin,
                password_stdin,
                systemd,
                service_user,
                force,
                take_threads,
            }),
            ServerCommand::Run { listen, data } => admin::server_run(listen, data),
            ServerCommand::Pair { data, user } => admin::server_pair(data, &user),
            ServerCommand::User { data, command } => match command {
                UserCommand::Add { name, admin: is_admin, password_stdin } => {
                    admin::user_add(data, &name, is_admin, password_stdin)
                }
                UserCommand::List => admin::user_list(data),
                UserCommand::Passwd { name, password_stdin } => admin::user_passwd(data, &name, password_stdin),
                UserCommand::Admin { name, revoke } => admin::user_admin(data, &name, revoke),
                UserCommand::Disable { name, enable } => admin::user_disable(data, &name, !enable),
                UserCommand::SignOut { name } => admin::user_sign_out(data, &name),
            },
            ServerCommand::Invite { data, days } => admin::invite(data, days),
            ServerCommand::Sync { data, change } => admin::server_sync(data, change.any().then_some(|sync| change.over(sync))),
            ServerCommand::Backup { dest, data } => admin::backup(data, &dest),
            ServerCommand::Restore { backup, data, replace } => admin::restore(&backup, data, replace),
        },
        Command::Sync { thread, once: _ } => commands::sync_once(thread.as_deref()),
        Command::Update { check: true, step: None } => update::check(),
        Command::Update { check: _, step: None } => update::run(true),
        Command::Update { step: Some(UpdateStep::Run), .. } => update::run(false),
        Command::Update { step: Some(UpdateStep::Restart), .. } => update::restart(),
        Command::Daemon { command } => match command {
            DaemonCommand::Run => commands::daemon_run(),
            DaemonCommand::Start => commands::ensure_daemon().map(|_| ()),
            DaemonCommand::Stop => commands::daemon_stop(),
            DaemonCommand::Restart { if_replaced, now } => commands::daemon_restart(if_replaced, now),
            DaemonCommand::Status => commands::daemon_status(),
            DaemonCommand::Compact => commands::daemon_compact(),
            DaemonCommand::Evict => commands::daemon_evict(),
            DaemonCommand::Logs { runs, json, path, report } => {
                let shown = match (json, path, report) {
                    (_, _, true) => commands::LogsShown::Report(std::env::current_dir().unwrap_or_else(|_| ".".into())),
                    (_, true, _) => commands::LogsShown::Paths,
                    (true, _, _) => commands::LogsShown::Json,
                    _ => commands::LogsShown::Text,
                };
                commands::daemon_logs(runs, shown)
            }
        },
        Command::Mcp { server: Some(server), token, .. } => mcp::serve_server(&server, token),
        Command::Mcp { thread, computer: Some(profile), token, host, .. } => {
            mcp::serve_computer(&thread.unwrap_or_default(), profile, token, host)
        }
        Command::Mcp { thread, checkout, token, ui, computer: None, .. } => {
            mcp::serve(&thread.unwrap_or_default(), checkout, token, ui)
        }
        Command::SampleTools { file } => mcp::serve_page_tools(&file),
        Command::SandboxRun { plan, in_network, command } => sandbox::run(&plan, in_network, &command),
        Command::SandboxInit { relay, command } => sandbox::init(&relay, &command),
        Command::Reference => {
            print!("{}", reference::markdown(&<Cli as clap::CommandFactory>::command()));
            Ok(())
        }
        Command::Agent { agent: AgentCommand::Local } => local_agent(),
        Command::Hook { agent, event } => {
            commands::hook(agent.as_deref(), &event);
            Ok(())
        }
        Command::AgyStatus { file } => {
            commands::agy_status(&file);
            Ok(())
        }
    }
}

/// `--keep`'s `<path>=<side>`, split at the last `=` as a path may hold one.
fn parse_keep(text: &str) -> Result<(String, MrSide), String> {
    let (path, side) = text.rsplit_once('=').ok_or_else(|| format!("{text:?} is not <path>=fork or <path>=target"))?;
    Ok((path.to_owned(), side.parse()?))
}

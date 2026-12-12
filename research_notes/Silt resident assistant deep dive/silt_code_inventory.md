# Silt code inventory for a per-workspace resident assistant

Researched 2026-12-12 against the working tree at `/home/user/silt` (HEAD `d5931e0`). Sources are the repository's own code, ADRs and docs, and open GitHub issues read through the REST API. Every path is relative to the repository root; `file:N` is a line number in that file as it stands at this commit. Nothing here comes from the web.

Three corrections to the earlier summary in `docs/research/orchestrator.md`, each verified below:
- **The daemon's `Request` enum has 270 variants, not "about 340"** (KQ2).
- **An exhaustive classification of every `Request` already exists**, for phones on the LAN: `Request::needs()` in `crates/silt-daemon/src/lan/needs.rs` (KQ2). It lives in `silt-daemon`, not in a pure crate.
- **A model-free gate on agent state changes already exists on the daemon**, for LAN pushes: `Lan::agent_changed` (KQ6).

## 1. The shared "session of Silt's own"

### Takeaway
Silt already has four separate hand-written loops that start an agent outside a thread's run (the judge, the agent probe, the page `sample`, and the full thread run); the judge's is the closest to what the assistant needs, and about 80 of its 663 lines are the reusable start, drive and stop loop. The judge's "read and search only" rule is enforced only by rejecting ACP permission requests, so it holds only for calls the agent chooses to ask about; a session limited to "Silt's assistant tools and nothing else" needs Silt's sandbox or per-agent tool switches, and only Claude Code has such a switch in the code today.

### Cited Findings

**What exists: the four loops**
- The judge: `async fn judge(thread, data_dir, JudgeStart) -> Result<Verdict, String>` resolves the agent's command (`registry::command`), builds the environment, optionally wraps it in Silt's sandbox (`crate::acp::sandboxed`), calls `silt_acp::start(start.for_agent(&info.id), sender)`, then loops on `silt_acp::Event`. — `crates/silt-daemon/src/judges.rs:587-663`
- On `Event::Ready { modes, settings, .. }` the judge sets the model with `Command::SetSetting` when a setting passes `crate::acp::is_model`, sets the mode `mode_for_preset(Preset::AskForEverything, modes)` with `Command::SetMode`, then sends `Command::Prompt { text, attachments: Vec::new() }`. It accumulates `Update::AgentText`, declines every `Event::Question` (`AnswerQuestion { answers: None }`), fails on `Event::SignIn`, parses the verdict at `Event::TurnEnded`, and always sends `Command::Stop` and waits up to `JUDGE_ENDING` (5 s) for `Event::Exited`. — `crates/silt-daemon/src/judges.rs:604-662`
- The judge's timeouts: `JUDGE_WAIT` 60 s for the whole check, `JUDGE_ENDING` 5 s. — `crates/silt-daemon/src/judges.rs:21-26`
- The judge is started with `mcp: None, load: None, sign_in_first: None, memory: None, instructions: None`, `cwd: run.checkout.clone()` (the thread's checkout), and the workspace's `env`. — `crates/silt-daemon/src/judges.rs:255-265`
- The judge reuses the thread run's token and sandbox: `AcpSandbox { reach: widened(reach, &run.folders), token, scratch: judge_scratch(..), workspace, thread, relayed: Vec::new() }`; with no sandbox on the thread's run, the judge runs unsandboxed. — `crates/silt-daemon/src/judges.rs:266-274`
- For the `local` agent the judge adds `self.local_env(&token)`. — `crates/silt-daemon/src/judges.rs:275-277`
- The judge's result returns to the core as `Event::Judged(Box<Judged>)` on `self.events`, keyed by `thread`, `run` number and `permission` id; a stale run number drops it. — `crates/silt-daemon/src/judges.rs:567-583`, `:315-322`
- The agent probe is a second copy of the same loop: `ask_agent(info, data_dir, ending)` starts an agent in `$SILT_HOME/asking-agents` with `mcp: None`, waits up to `PROBE_WAIT` (90 s) for `Event::Ready`, stops it, waits `PROBES_ENDING` (5 s). — `crates/silt-daemon/src/acp.rs:3107-3169`, `:2978-2980`
- The page `sample` is not ACP: `silt_agents::oneshot::ask_claude(question, images, tools, model, cwd, stop, heard)` runs the `claude` binary in print mode inside `tokio::task::spawn_blocking`, and streams through `BusEvent::Sample { ask, text }`. — `crates/silt-daemon/src/sample.rs:109-139`, `crates/silt-agents/src/oneshot.rs:78-86`
- `sample`'s limits: 4 questions a minute per artifact (`PER_MINUTE`), 3 at once machine-wide (`AT_ONCE`), 110 s a run (`RUN_LIMIT`), question and answer capped at 256 KiB. — `crates/silt-daemon/src/sample.rs:17-21`, `crates/silt-agents/src/oneshot.rs:13-15`, `:41`
- `sample` already offers MCP tools to a no-thread question: `offer_tools` writes `$SILT_HOME/sample/tools/<ask>.json`, builds an MCP config that runs `silt sample-tools <file>` as a server named `page`, and allows only `mcp__page__<tool>`. Tool calls come back as `Request::SampleToolCall` and reach the page over `BusEvent::SampleTool`. — `crates/silt-daemon/src/sample.rs:144-202`
- The full thread run: `acp_start_placed` mints a run token, builds `Start` through `agent_start`, calls `spawn_agent`, and inserts an `AcpRun` (about 75 fields). — `crates/silt-daemon/src/acp.rs:869-1012`, `:35-192`
- `spawn_agent` does the same command, environment and sandbox steps as `judge()`, plus `lifecycle::RunLog`, `memory_folder`, `everywhere_instructions`; it forwards each event to the core as `Event::Acp { thread, run, event }`. — `crates/silt-daemon/src/acp.rs:3463-3523`

**What `silt_acp` exposes**
- `pub fn start(start: Start, events: mpsc::UnboundedSender<Event>) -> AgentHandle`; `AgentHandle::send(Command) -> bool`, `end_now()`. — `crates/silt-acp/src/host.rs:514-517`, `:448-500`
- `Start { program, args, env, cwd, mcp: Option<McpStart>, load, sign_in_first, memory, instructions }`. — `crates/silt-acp/src/host.rs:36-54`
- `Command`: `Prompt`, `Cancel`, `Interrupt`, `Steer`, `Answer`, `AnswerQuestion`, `SetMode`, `SetSetting`, `Stop`. — `crates/silt-acp/src/host.rs:79-114`
- `Event`: `Ready { session, loaded, agent, modes, settings, accepts, reports_work, steers }`, `Steered`, `Working`, `Update`, `ModeChanged`, `Settings`, `Commands`, `Suggestion`, `Refused`, `Permission`, `Question`, `SignIn`, `TurnUsage`, `Context`, `TurnEnded`, `Failed`, `Milestone`, `Exited`. — `crates/silt-acp/src/host.rs:370-426`
- Start-up limits: `START_WAIT` 180 s ("`npx` may first download the agent"), `SIGN_IN_WAIT` 600 s, `SETTLING` 30 s for modes and settings before a prompt. — `crates/silt-acp/src/host.rs:519-559`

**How MCP servers reach the agent**
- Exactly one MCP server can be passed, always named `silt`: `McpServer::Stdio(McpServerStdio::new("silt", mcp.command).args(..).env(..))`, in both protocol versions, on `session/new` and `session/load`. — `crates/silt-acp/src/v1.rs:87-92`, `:192`, `:228`; `crates/silt-acp/src/v2.rs:51-56`, `:154`, `:179`
- Copilot (`github-copilot-cli`) refuses a stdio server in `session/new`, so `Start::for_agent` moves it to `--additional-mcp-config` on the command line. — `crates/silt-acp/src/host.rs:56-75`
- A thread's run starts `silt mcp --thread <id> --checkout <path> --ui --token <token>` with `mcp_env` (`SILT_HOME`, `XDG_RUNTIME_DIR`, `PLAYWRIGHT_BROWSERS_PATH`, `SILT_CHROMIUM`). — `crates/silt-daemon/src/acp.rs:1038-1051`, `:2815-2825`
- In Silt's sandbox the MCP server's env gains the `SILT_RUN_*` variables, so it reaches the daemon through the run's channel. — `crates/silt-daemon/src/acp.rs:2797-2799`
- `silt mcp`'s backend wraps each daemon request in `Request::Scoped { token, asking }` when it has a token, and otherwise sends it bare on the main socket (the person's authority). — `crates/silt-cli/src/mcp.rs:83-94`, `:54-61`
- `silt_mcp::Backend` has `listed()` ("tools of its own to offer instead of Silt's") and `extra()` (tools beside Silt's) and `more_instructions()`. — `crates/silt-mcp/src/lib.rs:15-52`

**How the judge restricts the agent, and what that restriction covers**
- The only restriction in the judge's loop is on `Event::Permission`: allow when `permission.tool_kind` is `"read"` or `"search"`, reject otherwise. — `crates/silt-daemon/src/judges.rs:626-635`
- The judge puts the agent in the mode for `Preset::AskForEverything`: mode ids `default`, `read-only`, `agent`, first match among those the agent offers. — `crates/silt-daemon/src/acp.rs:3234-3243`, `:3277-3283`
- `mode_for_preset` returns `None` for an agent that offers none of those ids; the judge then sets no mode. — `crates/silt-daemon/src/acp.rs:3277-3283`, `crates/silt-daemon/src/judges.rs:617-622`
- The only per-agent tool switch in `silt-acp` is Claude's: `session_meta` sends `claudeCode.options.disallowedTools = ["Artifact","ArtifactData","ArtifactComments"]`, optional `settings.autoMemoryDirectory`, and `systemPrompt.append`. "Other agents ignore it." — `crates/silt-acp/src/lib.rs:16-36`
- Print mode shows the full lock-down that exists for Claude Code only: `--tools "" --strict-mcp-config --setting-sources project --permission-mode dontAsk --mcp-config <cfg> --allowedTools <list>`. — `crates/silt-agents/src/oneshot.rs:23-39`
- Built-in knowledge of modes exists per agent id in `silt_acp::built_in` (Claude: `default`, `acceptEdits`, `plan`, `auto`); `presents_plans` is true only for `claude-acp`. — `crates/silt-acp/src/modes.rs:88-110`
- Silt's sandbox backends are `Bubblewrap` (Linux) and `Seatbelt` (macOS) only; `unavailable()` answers "Seatbelt runs on macOS only" elsewhere. — `crates/silt-workspace/src/reach.rs:63-75`, `crates/silt-daemon/src/sandbox.rs:844-861`
- A sandboxed run gets read-only mounts of the agent's program paths, `$SILT_HOME/agents`, `$SILT_HOME/skills`, the thread's attachments and `$SILT_HOME/memory/everywhere`. — `crates/silt-daemon/src/acp.rs:2770-2778`
- A sandboxed run can reach only the agents' socket, where `serve_as(.., Authority::Run)` refuses everything but `Request::Scoped`. — `crates/silt-daemon/src/server.rs:619-643`, `:707-709`

**Text streaming**
- A thread run streams with `announce_text(thread, TextKind::Message, &text, after)` → `BusEvent::AgentText { thread, kind, text, tool_use_id, restart, after }`, sent only when a browser listens (`self.heard()`). — `crates/silt-daemon/src/acp.rs:2266-2275`, `crates/silt-daemon/src/bus.rs:50-55`
- The whole `AgentStatus` is re-announced at most every `STATUS_EVERY` (1 s) while only words stream. — `crates/silt-daemon/src/acp.rs:1961-1969`, `:3537-3539`
- `sample` streams by a free-form name, not a thread: `BusEvent::Sample { ask: String, text: String }`. — `crates/silt-daemon/src/sample.rs:123-127`, `crates/silt-daemon/src/protocol.rs:3323-3394`

**Start-up cost and warm processes**
- Issue #253 states the cost: "Starting an agent's ACP adapter takes a second or two before the model is even asked, on every command", and proposes one judge process kept ready per thread. It is open and has no milestone. — GitHub issue #253 (`gh api repos/urcra/silt/issues/253`)
- No ACP process is kept warm: the judge and the probe both send `Command::Stop` after one use. — `crates/silt-daemon/src/judges.rs:653`, `crates/silt-daemon/src/acp.rs:3157`
- What is cached instead is each agent's modes and settings, in `agents-seen.json` (`SEEN`), asked again after `ASK_AGAIN_MS` (24 h). — `crates/silt-daemon/src/acp.rs:2914`, `:2975`
- The one long-lived model process is the local model's `llama-server`, unloaded after `IDLE` (10 min). — `crates/silt-daemon/src/gateway.rs:24`, `:305`

**The two sides (ADR 0169) and the log (ADR 0173)**
- ADR 0169 gives the agent's side "threads, sessions, transcripts and ACP runs, including permissions, questions and streamed text", and "the queue, asks, inbox, memory and plugins". — `docs/adr/0169-the-agents-side-never-waits-on-the-files-side.md` (Decision, "What each side owns")
- `Request::routed()` sends to the files' side: `Record`, `Recording`, `StopRecording`, `Unwritten`, `Waiting`, `Handoff`, `HandOff`, `StopHandoff`, `LargeScans`, `IgnoreLargeScan`, `DismissLargeScan`, `WarnAgain`, whole-thread `Diff` and `DiffStats`, `FileAt`, `BrowserDeltas`, `Fork`, `Resume`, `Pull`, `Revert`, `MrCreate`, `MrApprove`. `StartSession`, `AcpStart`, `DesignStart` are `Carried`; `AcpPrompt` is `Prompt`; everything else is `Agent`. — `crates/silt-daemon/src/route.rs:27-67`
- A carried start runs in three steps across sides: `acp_start_plan` (agent's), `place_agent` (files', guarded by `self.files_side()?`), `acp_start_placed` (agent's). — `crates/silt-daemon/src/route.rs:147-172`, `crates/silt-daemon/src/acp.rs:756-869`
- The conversation is the agent's side's to write: `append_conv` on the files' side forwards with `on_agent`. — `crates/silt-daemon/src/core.rs:3597-3611`
- Memory threads are the files' side's: `wake_memory_threads` forwards to it, and `tick_files` calls `drive_memory_threads`. — `crates/silt-daemon/src/memory_threads.rs:33-41`, `crates/silt-daemon/src/core.rs:2226-2229`
- Agent events are kept off the core where they cost a turn: "Only the log reads them: each would cost the agent's side a turn" (milestones are filtered in `spawn_agent`). — `crates/silt-daemon/src/acp.rs:3511-3516`
- A turn of 250 ms or more is logged as `an event held its side` with its `parts` and `notes`; "call `self.pulse.note` where a request's size matters". — `docs/contributing.md:119`, `crates/silt-daemon/src/pulse.rs:21-22`
- CLAUDE.md's rule: "Something new that can hold a side up gets a step of its own there." — `CLAUDE.md` (Pitfalls, "A slow or stuck daemon")

### Inferences
- **A reusable "utility session" needs these inputs:** `AgentInfo`; model; `cwd`; env; an optional `McpStart` (the judge passes none today); an optional `AcpSandbox`; a permission policy as a function `(&Permission) -> allow | reject` (the judge's is `tool_kind in {read, search}`); a deadline; and an output mode (collect text, or stream each `AgentText` to a callback). The judge fits with "collect"; the assistant needs "stream" plus multi-turn (`Command::Prompt` again after `TurnEnded` instead of `Stop`).
- **Moving `sample` onto it is not a drop-in.** `sample` is Claude print mode with a hard tool lock-down that ACP sessions do not have for other agents; routing `sample` through ACP would loosen that lock-down unless the tool restriction problem is solved first.
- **The extraction is small in call sites:** `judge()` (one caller, `spawn_judge`), `ask_agent()` (one caller, `probe_agent`), and the body of `spawn_agent` share the same ten steps. The invasive part is not the loop but the missing pieces around it (below).
- **"Only Silt's assistant tools" cannot be guaranteed by the judge's mechanism.** Rejecting permission requests stops only calls the agent asks about. An agent in a mode that reads without asking (the default for most) can read any file its process can open, including other workspaces' checkouts and `$SILT_HOME/silt.sqlite`, unless it runs in Silt's sandbox. So the decided rule "an assistant on Claude Code must never read a workspace that allows only Copilot" requires one of: (a) Silt's sandbox with an empty reach for every assistant session (Linux and macOS only), (b) a per-agent "no built-in tools" switch, which exists only for Claude (`disallowedTools` in `session_meta`, `--tools ""` in print mode), or (c) refusing agents and platforms that offer neither.
- **A second MCP server name is needed or the `silt` one must be re-pointed.** `v1.rs`/`v2.rs` hard-code one server named `silt`. The cheapest route is to keep the name and pass a different `McpStart` (for example `silt assistant-tools --workspace <id> --token <t>`), whose `Backend::listed()` returns only the assistant's tools, as `silt sample-tools` does.
- **The assistant's session belongs to the agent's side.** Its tool calls must enter through `Doors::send` like any connection's requests, so that `MrApprove`, `MrCreate`, `Fork`, `Resume` go to the files' side and `AcpStart` is carried; calling `Core` methods directly from the session's task would break ADR 0169.
- **Each assistant session event that reaches the core is a turn of the agent's side.** Streaming words should bypass the core (straight to the bus, as `sample` does) and only turn ends, tool calls and recorded exchanges should take a turn.

### Gaps
- I did not measure agent start-up time; "a second or two" is issue #253's statement.
- Which agents besides Claude honour a "no tools" or "MCP tools only" option over ACP is not in the code. `crates/silt-acp/src/modes.rs` and the adapters in `crates/silt-agents/src/` carry no such capability flag. It has to be probed per agent.
- Whether an ACP agent may be left idle between prompts without cost or timeout (needed for "the session stays up while the person is talking") is not exercised anywhere outside a thread's run.

## 2. The caller and the classification

### Takeaway
`Authority` is a two-value enum checked in one `match` arm, and a run's reach is decided by a long chain of `if let Request::X = *asking` blocks in `Core::request`; adding a third caller is mechanical at the socket and invasive in the core, because only five requests honour `self.scope` today and no list view filters by workspace on the daemon. The exhaustive classification the design wants already has a working precedent, `Request::needs()`, which sorts all 270 variants into eight needs; it sits in `silt-daemon` because `Request` is defined there.

### Cited Findings

**The caller today**
- `enum Authority { Person, Run }`. `Person`: "anything". `Run`: "only requests that carry its token". — `crates/silt-daemon/src/server.rs:667-674`
- The whole enforcement at the connection: `Ok(request) if authority == Authority::Run && !matches!(request, Request::Scoped { .. }) => Response::error("a sandboxed agent's run may only ask with its run's token")`. — `crates/silt-daemon/src/server.rs:707-709`
- Two listeners: the main socket (`listen`, peer uid checked, `Authority::Person`) and the agents' socket (`listen_for_agents`, `Authority::Run`, no front door: `Queues { doors, front: None }`). — `crates/silt-daemon/src/server.rs:600-643`
- `Request::Scoped { token, asking: Box<Request> }` is handled in `Core::request` by 15 special cases before the general path: `Hook`, `PutArtifact`, `ArtifactGuide`, `DesignSkillUsed`, `ArtifactRead`, `PageData`, `PageAssets`, the five ask requests, `Escalate`, `Agents`/`Message`, `PageAsset`, `RoomAgent`, `DocData`, `SheetData`, `PluginTools`/`PluginCall`/`PluginWait`. Each resolves the thread with `self.run_thread(&token)`. — `crates/silt-daemon/src/core.rs:1139-1309`
- The general path: `scope_of(&token, &asking)` allows only `HistoryRead`, `HistorySearch`, `FileHistory`, `InFlight`, `Search` ("an agent's history tools may only read history"), then sets `self.scope = Some(workspace)`, re-enters `self.request(*asking, reply)`, and clears it. — `crates/silt-daemon/src/workspaces.rs:597-620`, `crates/silt-daemon/src/core.rs:1310-1320`
- `Scope { workspace: WorkspaceId, project: Option<String> }`; the project is set only in a Local only workspace without `wide_history`. — `crates/silt-daemon/src/workspaces.rs:859-871`, `:616-619`
- `self.scope` is read in three helpers: `in_scope(family)`, `scoped_results(results)`, `scope_allows_clone(cwd)`; they have three call sites: `find_thread` prefix match (`core.rs:3845`), `Request::Search` (`core.rs:1814`), `Request::InFlight` (`core.rs:1924`). — `crates/silt-daemon/src/workspaces.rs:657-702`
- The same "set a field, re-enter, clear it" pattern is used for `OnServer`: `self.asked_server = Some(server); Box::pin(self.request(*asking, reply)).await; self.asked_server = None`. — `crates/silt-daemon/src/core.rs:1128-1138`
- Run tokens: table `run_tokens (hash, thread_id, workspace, project, created_ms)`; `RunToken { thread, workspace, project }`; minted as two random UUIDs in hex and stored by BLAKE3 hash; removed per thread with `remove_run_tokens`. — `crates/silt-store/src/lib.rs:488`, `:1096-1165`; `crates/silt-daemon/src/workspaces.rs:894-904`; `crates/silt-store/migrations/20261114031711_workspaces.up.sql:16`
- `run_thread(token)` reads the token's thread from the store. — `crates/silt-daemon/src/page.rs:310-319`

**The web API's auth**
- The loopback listener binds `127.0.0.1`, makes one random `token` per daemon start, and layers `authenticate` (Bearer header, or `token=` in the query for the WebSocket) and `local_host_only` (Host must be `127.0.0.1:<port>` or `localhost:<port>`). — `crates/silt-daemon/src/web.rs:109-157`, `:561-587`
- Every route maps to a `Request` and goes through `answer(web, request)`, which calls `web.doors.send(request, reply)`. — `crates/silt-daemon/src/web.rs:655-706`
- `web.rs` declares 223 `.route(` calls. — `crates/silt-daemon/src/web.rs` (count of `.route(`)
- The LAN listener reuses `api_routes()` behind `phone_authenticate` (session cookie, `x-silt-request: 1`, same-origin on writes) and checks every request in `answer` with `allowed_for_phone(lan, &request)`. — `crates/silt-daemon/src/web.rs:159-177`, `:692-695`, `:3229-3263`
- The hosted app's API is the server's `/app/api/...` with a catch-all `"/app/api/{*rest}"`; writes go through `write_as(server, browser, family, thread, also, op)`, which checks `browser.capabilities.review`. — `crates/silt-server/src/app.rs:42-59`, `crates/silt-server/src/writes.rs:44-57`
- Relayed commands are checked again on the daemon in `checked(server, command)`: the sender must be this machine's own user on that server, the thread must be homed at that server, and `command.capabilities.allow(&command.command)` must pass. — `crates/silt-daemon/src/control.rs:298-313`

**The existing exhaustive classification**
- `impl Request { pub(crate) fn needs(&self) -> Need }` is a `match` with no wildcard arm: "Every request is named, so a new one has to be placed." — `crates/silt-daemon/src/lan/needs.rs:1-4`, `:43-319`
- `enum Need { Read, AnswerPermissions, SendPrompts, RunAgents, Review, Sample, PageTools, Machine }`; `Need::allowed(&Capabilities)`; `Machine` is never allowed to a phone. — `crates/silt-daemon/src/lan/needs.rs:10-41`
- Its sizes, counted from the match arms: `Read` 100, `AnswerPermissions` 4, `SendPrompts` 14, `RunAgents` 13, `Review` 10, `Sample` 6, `PageTools` 2, `Machine` 121 (plus `AcpStart` with `options.sandbox` set, which is `Machine` by a guard). Total 270. — `crates/silt-daemon/src/lan/needs.rs:47-316`
- The classification can depend on a field, not only the variant: `Self::AcpStart { options, .. } if options.sandbox.is_some() => Machine`. — `crates/silt-daemon/src/lan/needs.rs:164-166`
- `Capabilities { answer_permissions, send_prompts, run_agents, review, sample, page_tools }` lives in `silt-proto`, with `allow(&RemoteCommand)`. — `crates/silt-proto/src/lib.rs:1822-1870`
- A third partial classification: `Request::is_view()` lists 30 read-only requests that go on the views queue (ADR 0127). — `crates/silt-daemon/src/protocol.rs:17-51`

**Size of `Request`**
- `pub enum Request` spans lines 57 to 1549 and has 270 variants (counted as lines at four-space indent starting with a capital letter; cross-checked against `needs()`'s arm count). — `crates/silt-daemon/src/protocol.rs:57-1549`
- `protocol.rs` re-exports view types from `silt_proto::view` and names daemon-internal types (`crate::plugins::*`, `crate::lan::Subscription`, `crate::connectors::PageConnector`) in its variants. — `crates/silt-daemon/src/protocol.rs:1-10` and uses of `crate::` in the file
- `silt-access` depends only on `apollo-parser`, `blake3`, `serde`, `serde_json` (and optional `ts-rs`); it classifies plugin calls, not daemon requests. — `crates/silt-access/Cargo.toml:13-21`, `crates/silt-access/src/` (`request.rs`, `data.rs`, `graphql.rs`, `schema.rs`, `judge.rs`, `adb.rs`)
- ADR 0004: pure crates have no I/O and build for wasm32; `silt-daemon` is wiring. — `docs/adr/0004-crate-boundaries-and-dependency-direction.md` (Decision)

**Workspace on the list views**
- `ThreadSummary.workspace: Option<String>` is filled on the daemon from `self.family_workspace(record.family).id`; "none from a server". — `crates/silt-daemon/src/views.rs:193`, `crates/silt-proto/src/view.rs:69-71`
- `MrSummary`, `SearchResult` and `Project` carry no workspace field. — `crates/silt-proto/src/view.rs:325-342`, `:228-244`, `:993-1006`
- The web UI filters by workspace in the browser (`web/src/workspaceFilter.ts`, `web/src/workspace.ts`); the switcher's kinds are `all`, `server`, `local`, and saved workspaces. — `web/src/components/WorkspaceSwitcher.tsx:14`, `:115-161`
- The daemon resolves a workspace three ways: `family_workspace(family)` (an org's claim first, then the pinned `family_workspaces` row, then the project's), `project_workspace(repo, clone)`, `start_workspace(thread, clone, chat_workspace)`. — `crates/silt-daemon/src/workspaces.rs:158-185`, `:704-736`

### Inferences

**A census of the 270 variants by what they do.** The grouping is mine, made from each variant's name and doc comment at `crates/silt-daemon/src/protocol.rs:57-1549`; a script checked that every variant is in exactly one group. Suggested class in brackets.

| # | Group | Count | Representative variants | Class for the assistant |
|---|---|---|---|---|
| 1 | Read views: threads, history, files, review | 48 | `Threads`, `Show`, `HistoryRead`, `HistorySearch`, `Search`, `Diff`, `DiffStats`, `Turns`, `Commits`, `Graph`, `MrList`, `MrShow`, `Inbox`, `Queue`, `Asks`, `Approvals`, `Access`, `AgentUsage`, `AcpAgents`, `Projects`, `Trash`, `Status` | Read, cut to the workspace |
| 2 | Read views: settings and machine state | 37 | `Workspaces`, `Devices`, `Org`, `People`, `Plugins`, `Models`, `Memory`, `MemoryOf`, `NetworkSettings`, `Storage`, `LanStatus`, `Themes`, `DesignCatalog`, `Subfolders`, `ImportCandidates` | Mostly read; several are not workspace data (`Subfolders` lists any directory, `ImportCandidates` and `FoundFolders` read agents' homes, `People` is an org admin view) and need a per-variant decision |
| 3 | Read views: artifacts and pages | 15 | `ArtifactListing`, `ArtifactRead`, `ArtifactContent`, `BlobSource`, `PageFiles`, `ArtifactGrants` | Read, cut to the workspace |
| 4 | Thread and agent actions | 31 | `AcpStart`, `AcpPrompt`, `AcpSteer`, `AcpCancel`, `AcpInterrupt`, `AcpStop`, `AcpMode`, `AcpSetting`, `AgentPreset`, `SetJudge`, `QueueAdd`..`QueueSend`, `Resume`, `Fork`, `Pull`, `Revert`, `CloudStart`, `DesignStart`, `Message`, `HandOff`, `Send` | Grant "start, prompt, steer and stop threads" (with the preset cap); `AgentPreset`, `AcpMode`, `SetJudge` raise what a thread may do and deserve a separate look |
| 5 | Asks between agents | 5 | `Ask`, `AskWait`, `AskStop`, `AskTake`, `Escalate` | Agent-only callers today; `AskStop`/`AskTake` are also the person's |
| 6 | Permission, plan and question answers | 3 | `AcpAnswer`, `AcpReply`, `EscalationAnswer` | Grant "answer permission requests and plans" |
| 7 | Merge requests: open and decide | 4 | `MrCreate`, `MrApprove`, `MrDecline`, `MrRequestChanges` | Grants "open" and "decide" |
| 8 | Review marks and comments | 5 | `Comment`, `Reply`, `ResolveComment`, `MrSeen`, `MarkThreadSeen` | Not named in the design's grant list |
| 9 | Per-person state | 4 | `ThreadState` (pin, snooze, settle, seen), `InboxRead`, `NotificationSetting`, `PinArtifact` | Grant "pin, snooze, settle and rename"; `NotificationSetting` is a setting |
| 10 | Project actions | 12 | `CloneProject`, `NewProject`, `AddClone`, `MakeProject`, `AssignProject`, `ProjectHome`, `SetRecordLimit`, `IgnoreLargeScan` | Grant "clone and make projects" for three; `AssignProject` and `ProjectHome` change which workspace and server govern a project, so Never |
| 11 | Sandbox reach | 9 | `ApprovalAnswer`, `GrantRevoke`, `FolderRevoke`, `RelayDevices`, `ReleaseDevice`, `AgentSandbox`, `PluginTrust`, `PluginRule`, `SetArtifactGrant` | "Widen reach" grant for `ApprovalAnswer`, `RelayDevices`, `AgentSandbox`; `PluginTrust`, `PluginRule` are Never by the design; revokes only narrow |
| 12 | Sharing, visibility, links, publishing | 6 | `SetVisibility`, `ThreadShare`, `ThreadLink`, `ThreadLinkRevoke`, `PublishToServer`, `ArchiveArtifact` | "Sharing" grant, off behind a warning |
| 13 | Delete, restore, purge, erase | 4 | `ThreadDelete`, `ThreadRestore`, `ThreadPurge`, `ThreadErase` | Trash is an ordinary grant; `ThreadPurge` and `ThreadErase` behind the warning |
| 14 | Import | 4 | `Import`, `ImportFound`, `ImportTheme`, `ImportPageConnectors` | Not named in the design |
| 15 | Settings | 30 | `SetWorkspaces`, `OrgChange`, `PeopleChange`, `LeaveOrg`, `DeviceChange`, `DeviceRevoke`, `PairPhone`, `LanTurn`..`LanForget`, `PluginTurn`, `PluginRemove`, `PluginSet`, `SetPageConnectors`, `SetConnectorSecret`, `AcpSignIn`, `SetNetworkSettings`, `SetStorage` | Never |
| 16 | Memory writes | 5 | `SetMemory`, `ForgetMemory`, `MoveMemory`, `SetCopilotMemory`, `SendCopilotMemory` | Its own workspace store only; never the memory everywhere |
| 17 | Local models and runtime | 3 | `ModelPull`, `ModelRemove`, `RuntimePull` | Not named in the design |
| 18 | Update and storage upkeep | 4 | `UpdateCheck`, `UpdateStart`, `Compact`, `Evict` | Not named in the design |
| 19 | Daemon lifecycle and front door | 8 | `Ping`, `AgentHomes`, `DaemonBuild`, `LongestEvents`, `RestartWhenIdle`, `OpenWeb`, `Reload`, `Shutdown` | Never (except `Ping`) |
| 20 | Capture and run plumbing | 10 | `StartSession`, `Hook`, `EndSession`, `CloneOf`, `Adopt`, `BindRunToken`, `RunRules`, `CloudLaunched`, `Scoped`, `OnServer` | Never; `Scoped` and `OnServer` are wrappers and must be classed by what they wrap |
| 21 | A run's own calls and page runtime writes | 23 | `PutArtifact`, `PluginTools`, `PluginCall`, `PluginWait`, `PageData`, `DocData`, `SheetData`, `RoomJoin`, `Sample`, `PublishArtifact`, `BrowserDeltas` | Never, or a later "push and open pull requests through plugins" grant for `PluginCall` |

- **Rough sizing:** about 100 read (groups 1 to 3), about 60 actions under a grant (4, 6, 7, 9, parts of 10 to 13), about 110 never or undecided. The existing `Need` split (100 read, 47 phone-grantable, 122 machine) is a usable first draft: `Read` → read, `Machine` → mostly never, and the 47 in between map onto the grants.
- **Where the classification can live.** A pure crate cannot `match` on `Request` without `Request` moving there, and `Request`'s variants name daemon-internal types. The working precedent splits it: the grant vocabulary and the policy check in a pure crate (`Capabilities` in `silt-proto`), the exhaustive `match` beside `Request` in `silt-daemon` (`lan/needs.rs`). For the assistant that would be `AssistantPolicy`, `Grant` and `Class { Read, Grant(Grant), Never }` in `silt-workspace`, and `impl Request { fn class(&self) -> Class }` in `silt-daemon`. The "doesn't compile until it's classed" property holds either way, because the match has no wildcard arm. The design note's "an exhaustive match in a pure crate" is not achievable as written without moving `protocol.rs`.
- **How invasive the third authority is.**
  - Socket: one new enum value and one arm in `serve_as` (2 sites), plus a way for the assistant's MCP server to connect as that authority. Options: a third listener (as `listen_for_agents`), or a token wrapper like `Scoped` on the agents' socket.
  - Core: `self.scope` works by filtering inside handlers, and only three call sites honour it. Every read handler the assistant may call must learn the filter. The cheapest uniform place is at the response: filter `Threads` by `ThreadSummary.workspace`; resolve a thread selector through `find_thread` (already scoped at `core.rs:3845`), which covers every per-thread read and action; filter `MrList` by the target thread's family; `Graph` by family; `Projects` by `project_workspace`; `Inbox` by each entry's thread; `Devices` by the workspace's server binding; `AgentUsage` by the workspace's env (which picks the agent's home).
  - `find_thread` being scoped is the load-bearing piece: 128 of the 270 variants carry a `thread` field (counted in `protocol.rs:57-1549`), and the handlers I read resolve it through `find_thread` (`crates/silt-daemon/src/core.rs:3838-3846`), which already applies `self.in_scope(record.family)`. I did not check all 128.
- **A sandboxed thread run must not be able to pose as the assistant.** The assistant's token has to be a different kind from a run token (a different table or a `kind` column), or a thread's agent holding its run token could ask for assistant-class requests.
- **Unsandboxed agents can already reach the main socket.** Any agent not in Silt's sandbox can run `silt` or open the socket with the person's uid, so `Authority::Person` is reachable from an unsandboxed assistant session. The classification only binds a session that is sandboxed, which ties this question to KQ1's.

### Gaps
- I classified the 270 variants from names and doc comments; I did not read every handler. Groups 2, 8, 14, 17 and 18 hold variants the design does not mention and that need a decision one by one.
- `web.rs` has routes whose handlers issue more than one `Request` (for example `ask_in_clone`); I did not check whether any route does work outside `Request`.
- The server's hosted-app authorisation beyond `write_as` and `Browser.capabilities` was not traced end to end.

## 3. Grants and policy

### Takeaway
`AskPolicy` and `auto_judge` are clean templates: a struct of `Option` fields with a `stricter` method, one field on `Policy`, one line in `Policy::stricter`, a default on `Defaults`, and UI in two components. The org's policy is plain JSON of the same `Policy` type, fetched every 3 seconds with the listing, so a new `assistant` field travels without a new endpoint. What has no precedent is attribution: neither a permission answer nor a merge request approval records who or what decided beyond the delta's actor.

### Cited Findings

**The templates**
- `AskPolicy { allowed: Option<bool>, agents: Option<BTreeSet<AgentKey>>, max_preset: Option<Preset>, at_once: Option<u8>, further: Option<bool> }`, all unset by default, with `stricter(&self, other)`, `check(agent, asked_itself, running) -> Result<(), AskRefusal>`, `preset_for(caller)`. — `crates/silt-workspace/src/asks.rs:12-110`
- It hangs on `Policy` as `pub asks: crate::AskPolicy` with `#[serde(default, skip_serializing_if = "crate::AskPolicy::is_empty")]`, and combines as `asks: self.asks.stricter(&other.asks)`. — `crates/silt-workspace/src/policy.rs:181-183`, `:283`
- `auto_judge: Option<Judge>` exists twice: on `Policy` (a rule that fixes it) and on `Defaults` (the workspace's default). An org's wins: `auto_judge: other.auto_judge.clone().or_else(|| self.auto_judge.clone())`, and `Rules::fixed_judge()` returns the judge and its `Source`. — `crates/silt-workspace/src/policy.rs:184-187`, `:285`; `crates/silt-workspace/src/workspace.rs:191-194`; `crates/silt-workspace/src/judge.rs:36-56`
- `Judge` is `Thread` or `Agent { agent, model }`. — `crates/silt-workspace/src/judge.rs:9-23`
- `Source { Local, Org { org, server } }` displays as "your rules" or "{org}'s policy on {host}". — `crates/silt-workspace/src/policy.rs:307-325`
- Files that mention `AskPolicy` or `auto_judge`: `silt-workspace` (`asks.rs`, `judge.rs`, `policy.rs`, `workspace.rs`, `lib.rs`), `silt-daemon` (`asks.rs`, `judges.rs`, `protocol.rs`), web (`components/AutoSettings.tsx`, `components/Workspaces.tsx`, `api.generated.ts`). — repository search for `AskPolicy|auto_judge`

**How rules combine and reach a machine**
- `Rules { workspace, local: &Policy, orgs: Vec<Result<&OrgPolicy, Source>> }`; `effective()` folds each fetched org policy in with `policy.stricter(&org.policy.without_local_only())`. — `crates/silt-workspace/src/policy.rs:486-507`
- A policy not fetched yet is an `Err(Source)`, and every `check_*` refuses with `Broken::WaitingForPolicy`. — `crates/silt-workspace/src/policy.rs:509-520`
- On the daemon: `Core::rules(workspace)` and `effective_policy(workspace)`; `orgs_of` takes the workspace's server and `also_claimed_by`. — `crates/silt-daemon/src/workspaces.rs:132-143`, `:225-233`
- The org's policy arrives with each listing: `drive_sync` spawns `remote.listing()` then `remote.org()` every `LISTING_INTERVAL` (3 s) and sends `Event::OrgPolicy { server, org, policy, claims, sync, defaults }`. — `crates/silt-daemon/src/sync.rs:18`, `:132-158`
- Kept in memory as `org_policies: HashMap<String, OrgPolicy>` and in the store's `org_policies` table. — `crates/silt-daemon/src/core.rs:351`, `crates/silt-store/migrations/20261114031711_workspaces.up.sql:24`
- On the server the policy is one JSON column: `policy: serde_json::from_str(&row.policy).unwrap_or_default()`, written by `OrgChange::Policy { policy }`. — `crates/silt-server/src/orgs.rs:55`, `:78`, `:319-322`
- `WorkspaceView` gives the UI `org_policy`, `waiting_for_policy`, `effective` side by side. — `crates/silt-daemon/src/workspaces.rs:253-269`

**Where rules are enforced for agents Silt starts**
- `check_acp_start(workspace, agent, preset, chosen, mode, on_local_model, sandbox)` runs `check_silt_sandbox`, `check_agent`, `check_model`, `check_preset`, `check_mode`, and lowers an unchosen preset to `policy.run_cap()`. — `crates/silt-daemon/src/workspaces.rs:748-785`
- `capped_preset(thread, preset)` holds the answering preset to the workspace's cap. — `crates/silt-daemon/src/workspaces.rs:789-794`
- The judge checks its own agent with `judge_allowed` (`rules.check_agent`), and `set_judge` refuses when `rules.fixed_judge()` is set: "{source} set who checks in {workspace}". — `crates/silt-daemon/src/judges.rs:282-295`, `:526-548`

**How permission answers are made today**
- `permission_asked`: (1) `decide_with(preset, kind, asks, option_kinds)` answers from the capped preset; (2) on `Preset::Auto` with no auto mode of the agent's own, `auto_check` puts the call to the judge; (3) otherwise `run.ask_person(permission)`. — `crates/silt-daemon/src/acp.rs:1529-1575`
- `decide_with`: `AskForEverything` never; `Plan` allows `read`/`search`; `AskBeforeCommands` and `Auto` allow `edit`/`read`/`search`; `FullAccess` everything; `Auto` also lets `silt_ask` through. — `crates/silt-daemon/src/presets.rs:41-63`
- The judge's verdict is applied by `answer(run, &permission, allow)` (`allow_once` else `allow_always`; `reject_once` else `reject_always`) and recorded with `record_verdict` → `silt_agents::acp::auto(call, verdict, reason, judge, ms)`. — `crates/silt-daemon/src/judges.rs:315-366`, `:554-560`; `crates/silt-agents/src/acp.rs:188`
- A verdict record shows in history as kind `auto` with `HistoryEntry.auto: Option<AutoView>`. — `crates/silt-proto/src/view.rs:464-466`
- The judge reads the call against the person's own last prompts (`run.auto.prompts`, capped at `silt_access::judge::PROMPTS`), the workspace cap and whether the run is sandboxed. — `crates/silt-daemon/src/judges.rs:102-108`, `:210-216`
- The person's answer is `Request::AcpAnswer { thread, id, option }` → `acp_command(&thread, Command::Answer { id, option })`. Nothing is recorded about who answered. — `crates/silt-daemon/src/core.rs:2115-2117`
- From elsewhere: `RemoteCommand::Answer { id, option }` → `Request::AcpAnswer`, `RemoteCommand::Reply` → `Request::AcpReply`, both gated by `capabilities.answer_permissions`. — `crates/silt-daemon/src/control.rs:323-324`, `crates/silt-proto/src/lib.rs:1844`
- The inbox carries `InboxAction::{ Permission { id, title, options }, Plan }`. — `crates/silt-proto/src/lib.rs:1477-1482`
- `silt_escalate`: the agent names a call Auto refused; the person answers with `Request::EscalationAnswer { thread, id, allow, words }`; an allow puts the call's hash in `run.auto.granted`, used once. — `crates/silt-daemon/src/judges.rs:401-493`
- ADR 0120: "An agent never answers another's permission request." — `docs/adr/0120-agents-ask-other-agents.md:42`

**How merge requests are decided**
- Daemon: `mr_approve(selector, keep)` appends `Op::Merge { from, mr: Some(id) }`, any `Op::SetContent` picks, `Op::Mr(MrOp::Approved { mr })`, then `append_conv(.., Author::User, ConvOp::Merged { from, mr, title, summary })`, then tells the target's agent with `self.notify(..)`. — `crates/silt-daemon/src/forks.rs:426-484`
- `mr_decline` appends `MrOp::Declined { mr, reason }`; `mr_request_changes` appends `MrOp::ChangesRequested`. — `crates/silt-daemon/src/forks.rs:486-500`
- Server (hosted app): `approve` writes the same three ops with `write_as(server, browser, family, request.target, ..)`. — `crates/silt-server/src/writes.rs:281-296`
- `MrOp::Approved { mr: DeltaId }` and `MrOp::Declined { mr, reason }` carry no actor; `MrOp::Guided { mr, guide, by: String }` is the one variant with a `by`. — `crates/silt-log/src/delta.rs:224-250`
- `MergeRequest` has `status`, `decided_ms`, `changes_requested`, `guide`, and no "decided by". — `crates/silt-log/src/family.rs:299-313`
- `Author` is `User`, `Agent { agent, session, tool_use_id }`, `Import`, `Others { sessions }`, `Agents { sessions }`. — `crates/silt-log/src/delta.rs:17-37`
- Stored deltas name enum variants by position: "last, as stored deltas name variants by position". — `crates/silt-log/src/delta.rs:98-100`, `:415-416`
- `MrApprove` and `MrCreate` are routed to the files' side. — `crates/silt-daemon/src/route.rs:62-63`
- The server builds inbox notes from MR ops (`mr_opened`, the decision kinds, `mr_changes_requested`). — `crates/silt-server/src/inbox.rs:85-124`

**How reach is widened today**
- Folders (ADR 0102): the agent calls `silt_folder_request` on its run's channel; the workspace's folder rules answer first; "an asked folder waits as an approval, bound to the hash of Silt's copy of the request"; the person grants for the run, the thread on this machine, or always in the workspace. — `docs/adr/0102-agents-ask-for-folders.md:17-27`
- Grants are kept in `reach/<thread>.json` as `FolderGrant { path, writable, scope: FolderScope::{Run { run }, Thread { until_ms }}, granted_ms }`; a grant "reaches the agent when its turn ends: Silt starts its sandbox again with the folder". — `crates/silt-daemon/src/folders.rs:1-35`
- Plugin approvals: `Request::Approvals` lists them; `Request::ApprovalAnswer { id, approve, hash, grant }` answers one "naming the hash of the request". — `crates/silt-daemon/src/protocol.rs:1071-1087`, `crates/silt-daemon/src/core.rs:1415-1417`
- Revokes: `GrantRevoke { id }`, `FolderRevoke { thread, path }`. — `crates/silt-daemon/src/protocol.rs:1103-1111`

### Inferences
- **An `AssistantPolicy` in the `AskPolicy` shape** would hold: `allowed: Option<bool>`; `agent: Option<Judge>`-like fixed agent and model; and one tri-state per grant (`Off`, `AskFirst`, `Allowed`) for start/steer, projects, per-person state, answer permissions, open MRs, decide MRs, plugin pushes, schedules, plus the three behind warnings (widen reach, share, purge); and caps (`max_preset`, threads at once, wakes an hour). `stricter` takes the lower of each tri-state and the org's agent over the person's, exactly as `Policy::stricter` does for `asks` and `auto_judge`. Touch points: one new file in `silt-workspace`, one field and one line in `policy.rs`, a default on `Defaults`, `protocol.rs` for the TS export, `api.generated.ts`, and the Workspaces settings component.
- **Old servers keep the field only if they round-trip unknown JSON.** The server parses the policy into `silt_workspace::Policy` and re-serialises it; a server built before the field existed would drop an org admin's `assistant` rules silently. That is the kind of change `PROTOCOL` exists for (the constant's history lists 21 and 22 for policy fields: `crates/silt-proto/src/lib.rs:35-38`).
- **Enforcement has one natural point:** where a request arrives under the assistant's authority, after `Request::class()`, before the handler: `Never` refuses; `Grant(g)` consults `effective_policy(workspace).assistant` and either runs, refuses, or parks the action as an approval for the person. Parking can reuse the plugin approvals machinery (a waiting item bound to a request hash, answered by `ApprovalAnswer`), which already has the UI, the hash binding and the `Approvals` bus event.
- **Answering permissions "as the Auto judge does" is mostly built.** The inputs the judge uses (`CallSaid`, `Context { cap, sandbox, prompts }`), the answer function, and the `auto` record all exist. The assistant's answer can be recorded with `acp::auto(call, "allow", reason, Some("the assistant"), ms)` with no wire change, since it is a JSON line inside `ConvOp::Native`.
- **MR approval attribution needs a log change.** The options are a new `MrOp` variant appended last (for example `ApprovedBy { mr, by }`), or a new `Author` variant appended last. Either changes what peers must decode, so it bumps `PROTOCOL`, and `merge_requests_in` (`crates/silt-log/src/family.rs:1012`), the server's `approve`, and `crates/silt-server/src/inbox.rs` must learn it. A cheaper, weaker alternative that changes no format: keep `MrOp::Approved` and write the attribution in the `ConvOp::Merged` line's neighbour as a Silt `notice` in the target thread.
- **"It may approve a merge request it opened" has no technical obstacle:** nothing in `mr_approve` compares the approver with the opener.

### Gaps
- I did not read `web/src/components/Workspaces.tsx` or `AutoSettings.tsx` to describe how person-versus-org rules are drawn; I only confirmed they are the two components that touch these fields.
- Whether an older server rejects or drops an unknown `Policy` field was not tested; the inference rests on `serde_json::from_str(..).unwrap_or_default()` and the absence of a `deny_unknown_fields` attribute on `Policy` (`crates/silt-workspace/src/policy.rs:84-88`).
- How host widenings are asked (as opposed to folders and plugin calls) was not traced; `Access` shows "what the gateway refused" but I found no request that grants a host to a running thread.
- ADR 0102 names the folder tool `silt_folder_request`, but a search of `crates/` finds no tool of that name; I did not locate the code path by which an agent asks for a folder, only where grants are kept (`folders.rs`) and answered (`ApprovalAnswer`).

## 4. The stream and the memory as reserved projects

### Takeaway
A reserved project is a naming convention with about 20 special-cased call sites across `silt-types`, `silt-git`, `silt-daemon` and `silt-server`, and `silt:memory` shows the full recipe including the protocol bump. The stream can be recorded with no new log operation: Silt already writes its own JSON records (`prompt`, `message`, `tool_call`, `tool_result`, `auto`, `usage`, `stop`) as `ConvOp::Native` lines of a session it registers itself. The hard part is identity: a workspace's id is a machine-local slug that no delta carries, so "the workspace's stream" has no cross-machine key today.

### Cited Findings

**Reserved projects**
- `CHATS = "silt:chats"`, `MEMORY = "silt:memory"`, `memory_project(Option<&str>)` → `silt:memory` or `silt:memory/<project>`, `remembered(project) -> Option<Option<&str>>`, `is_memory`, `is_personal(project) = is_chat || is_memory`. "No remote or folder normalizes to a name with `:` before its first `/`, so it can't name a repository." — `crates/silt-types/src/lib.rs:26-66`
- Git side: `Repo::init_chat`, `Repo::init_memory(folder, &name)`, `is_chat()`, `memory_project()`, and a chat's workspace kept in local git config: `chat_workspace()` reads `WORKSPACE_KEY` "from its local config, which no delta ever writes". — `crates/silt-git/src/lib.rs:300-365`
- Daemon special cases: thread lists skip memory (`views.rs:139`), search skips memory (`views.rs:748`, `history.rs:757`), projects list skips personal (`projects.rs:35`), control reports hide personal projects' names (`control.rs:156`), checkout handling (`core.rs:2312-2318`, `:4188`, `:4217`, `:4262-4263`), sync (`sync.rs:629-632`, `:666`), sessions (`sessions.rs:432`), resume (`resume.rs:239`), erase (`erase.rs:122`), homes (`homes.rs:165-178`). — the listed lines
- Server special cases: visibility forced private for memory (`lib.rs:823-824`), placement and listing (`lib.rs:1030-1051`), search (`lib.rs:1146`), browse listing (`browse.rs:213`), visibility rules (`visibility.rs:104`, `:129`), projects (`projects.rs:44`, `:78`, `:92`), orgs (`orgs.rs:125`, `:195-197`, `:290`), claims (`silt-proto/src/lib.rs:1051`). — the listed lines

**How `silt:memory` was added (ADR 0137)**
- "A thread of a reserved project: `silt:memory/<project>` for a project's, `silt:memory` for the memory everywhere... never placed in an org, and its threads are always `Private`; the server refuses to share one. `PROTOCOL` goes to 26, so a memory thread never reaches a server that would place it in an org." — `docs/adr/0137-agents-memory-follows-the-person.md` (Decision)
- "One thread per store, made once: a machine adopts the thread a server lists for the store; it makes one only after the server that would hold it has answered a listing since the daemon started... Should they still, the oldest is kept. No id is derived from what's known, which anyone could claim on the server first." — same
- "Always recorded, never leased: ... checked out without the thread's lease, so every machine holds it at once and none continues it in a fork." — same
- "Not a thread to list: memory threads are left out of the thread lists, search and the graph." — same
- In code: `drive_memory_threads` runs every `EVERY` (60 s) on the files' side; `keep_memory_thread` picks the oldest listed thread (`min_by_key(created_ms, id)`), adopts it (`adopt_memory_thread`), or creates one with `create_thread(folder, false, true, None)` only when `may_make_memory_thread` (the home server "has listed what it holds since the daemon started"). — `crates/silt-daemon/src/memory_threads.rs:17`, `:46-125`
- Where it syncs: a project's memory "goes where the project does, and the memory everywhere where chats do": `new_home_in` returns `self.workspace_home(default_workspace)` for `remembered(project) == Some(None)`. — `crates/silt-daemon/src/homes.rs:162-171`
- `PROTOCOL` is 31 now, and `CHANGELOG.md:12` says "Protocol version 31."; a test holds them equal. — `crates/silt-proto/src/lib.rs:45`, `CHANGELOG.md:12`, `crates/silt-site/src/changelog.rs:207-209`, `:298`

**Recording a conversation that is no agent's transcript**
- `ConvOp` kinds: `SessionStarted`, `Native { session, file, line }`, `Attachment`, `Turn { session, mark }`, `CloudSession`, `Title(String)`, `SessionDir`, `Merged`, `SessionContinued`, `SessionTranslated`, `Rewound`. There is no free-form message op; every line belongs to a `SessionRef { agent, id }`. — `crates/silt-log/src/delta.rs:346-425`
- Silt's own record format is the adapter `acp::Acp` (`AGENT = "acp"`): "Silt writes these records itself as the agent works, one JSON object per line: `session`, `prompt`, `wake`, `message`, `thought`, `tool_call`, `tool_result`, `plan` and `stop`", plus `auto`, `usage`, `artifact`, `task`, `within`. — `crates/silt-agents/src/acp.rs:1-16`, `:20-270`
- `prompt(text, by, attached, media)` carries who it is by; the daemon already prompts as `"Silt"` (`SILT`). — `crates/silt-agents/src/acp.rs:44`, `crates/silt-daemon/src/judges.rs:30-31`, `:394`
- The daemon registers such a session itself: `register_session(NewSession { agent: &acp::Acp, id: uuid, thread, family, checkout_id, agent_cwd, checkout_root, transcript: None, .. })`, then `record_acp(thread, &acp::session(agent_id, name, native))`. — `crates/silt-daemon/src/acp.rs:2221-2240`
- `record_acp` writes through `record_line(&session, "main", line, None)` → `stage_line` → `ConvOp::Native`, parsing the line with the adapter's reader to get the texts to index. — `crates/silt-daemon/src/acp.rs:2701-2706`, `crates/silt-daemon/src/sessions.rs:1303-1335`
- `record_acp` needs `self.acp[thread].session`; without a running `AcpRun` it returns `Ok(())` and records nothing. — `crates/silt-daemon/src/acp.rs:2701-2704`
- A session needs a thread and a checkout (`checkout_id`, `agent_cwd`); chats get one from `chats::new_folder_in(data_dir, words, workspace)` and `create_thread(&folder, false, false, None)`. — `crates/silt-daemon/src/acp.rs:844-848`, `crates/silt-daemon/src/chats.rs:45-58`
- The web composer's prompt becomes `Request::AcpPrompt { thread, text, plan, attachments }` → `send_prompt(thread, author, text, files)`. — `crates/silt-daemon/src/core.rs:2061`, `crates/silt-daemon/src/acp.rs:1326`
- The server writes comments and MR ops as ops of the person's (`write_as`), never conversation lines of a session, except `ConvOp::Merged`. — `crates/silt-server/src/writes.rs:44-57`, `:281-296`

**Indexing, redaction, rendering**
- Daemon search is SQLite FTS5: `CREATE VIRTUAL TABLE search USING fts5`, with `search_threads` mapping rows to threads; rows are inserted with the deltas (`insert_search_rows_in`). — `crates/silt-store/migrations/20261020005329_init.up.sql:65`, `crates/silt-store/migrations/20261020223420_search_threads.up.sql:1-3`, `crates/silt-store/src/lib.rs:2137`, `:2200`, `:2362`
- The server has its own index (`crates/silt-server/src/index.rs`, 502 lines) and drops memory hits (`lib.rs:1146`). — the listed files
- Redaction happens at push for every delta: `self.redactor.redact_delta(delta)`. — `crates/silt-daemon/src/sync.rs:191-211`
- `HistoryEntry.kind` values: `user`, `wake`, `notice`, `assistant`, `thinking`, `tool_call`, `tool_result`, `compaction`, `merge`, `pull`, and by the optional fields `image`, `artifact`, `usage`, `plan`, `task`, `auto`. — `crates/silt-proto/src/view.rs:423-471`
- `primer(thread)` renders a thread's conversation for a new session within `PRIMED_BUDGET`. — `crates/silt-daemon/src/resume.rs:353-359`

**Memory: how stores are keyed, and where workspaces come in**
- The memory everywhere is one folder per machine: `everywhere_dir(data_dir) = $SILT_HOME/memory/everywhere`; sharing is one switch in `memory.json`. — `crates/silt-agents/src/memory.rs:47-60`
- A project's store is Claude Code's memory folder for the project's clone (`project_memory_store` picks the `claude` store of kind `Memory`), resolved with the workspace's env. — `crates/silt-daemon/src/agent_memory.rs:166-187`
- `memory_places()` = the everywhere folder plus one per non-personal clone. — `crates/silt-daemon/src/memory_threads.rs:61-73`
- Every ACP run is told the everywhere index (`everywhere_instructions` → `everywhere_prompt`) when its adapter `reads_everywhere()`, regardless of workspace. — `crates/silt-daemon/src/acp.rs:3456-3461`, `:3491`; `crates/silt-agents/src/memory.rs:353-372`
- The MCP memory tools (`silt_memory_search`, `silt_memory_read`, `silt_memory_write`) read `project_memory()` (from the run's own checkout) and `everywhere()` directly from disk, with no token and no workspace check. — `crates/silt-cli/src/mcp.rs:183-250`, `:254-284`
- ADR 0137: "Memory is the person's own... never comes from another person: memory goes into prompts, so someone else's is untrusted input (ADR 0016)." — `docs/adr/0137-agents-memory-follows-the-person.md` (Decision)

**Workspace identity**
- `WorkspaceId` is a slug of at most 40 characters, made from a name (`from_name`). Workspaces are a per-machine file (`SetWorkspaces`: "as `workspaces.json` keeps them"). — `crates/silt-workspace/src/workspace.rs:9-36`, `crates/silt-daemon/src/protocol.rs:1355`
- Only one workspace per org's server is enforced (`TwoOrgWorkspaces`); several plain workspaces may bind the same server. — `crates/silt-workspace/src/workspace.rs:426-427`
- A family's workspace is pinned locally (`family_workspaces` table, `pin_workspace`) at creation and import; a family pulled from a server has no pin and falls back to its project's workspace. — `crates/silt-daemon/src/workspaces.rs:166-185`, `:200-204`; `crates/silt-daemon/src/sessions.rs:471`
- `ThreadSummary.workspace`: "The workspace it's in on this machine (ADR 0065); none from a server." — `crates/silt-proto/src/view.rs:69-71`

### Inferences
- **The stream needs no new `ConvOp`.** A thread of a new reserved project, with a folder of its own as checkout (as a chat's), a session of `acp::Acp` registered by the daemon, and `record_line` for each record gives prompts, answers, tool calls, results and `auto` verdicts, all indexed, redacted on push, rendered by today's history views, and readable by `primer()`. What is missing is small: a way to call `record_line` for a session with no `AcpRun` (today's `record_acp` requires one), and fields the records lack (which machine and model answered; "scheduled" or "woken by event" as the prompt's `by`).
- **Each machine would write its own session in the shared stream thread**, since a session id is registered per daemon. Two machines appending to one thread is what memory threads already do "without the thread's lease"; the stream must likewise be unleased, or the second machine's exchanges are refused or forked.
- **A new reserved name needs the whole recipe:** constants and predicates in `silt-types` (and `is_personal` extended); a `Repo::init_*` marker in `silt-git`; the roughly 20 call sites above revisited one by one (the stream should be searchable but only by its workspace's assistant and its person; it should not be in thread lists, the graph or the projects list; it must never be placed in an org or shared); a server-side refusal to share; and a `PROTOCOL` bump from 31 to 32 with its `CHANGELOG.md` line, for the same reason 26 was needed.
- **`silt:memory/<x>` cannot be reused for a workspace store** without ambiguity: `remembered()` reads anything after `silt:memory/` as a project name. A distinct prefix is needed.
- **A per-workspace memory store** maps onto the existing machinery as: a folder such as `$SILT_HOME/assistant/<workspace>/memory`, added to `memory_places()`; its home `workspace_home(workspace)` rather than the default workspace's; `keep_memory_thread`'s adopt-or-create logic unchanged. The viewer's `MemoryView { project: Option<String>, .. }` needs a third kind.
- **Nothing in an unsandboxed, non-isolated workspace stops workspace A's agent from reading workspace B's memory today.** The barriers that exist are indirect: the MCP tools only look at the run's own checkout's project and the everywhere store; Silt's sandbox mounts only the everywhere store read-only; `isolated` denies other workspaces' folders. The memory everywhere is by design one store across all workspaces. So "the assistant reads only its workspace's memory" depends on the assistant's own tools, not on any file barrier.
- **The cross-machine key is the open problem.** If the stream's project is named by the workspace's slug, two machines agree only if the person gave the workspace the same id on both, and a machine that pulls the stream cannot tell which workspace it belongs to except by that name. If it is named by the server, two workspaces on one server share a stream. Org workspaces are the easy case (one per server).

### Gaps
- I did not read `crates/silt-daemon/src/erase.rs` (325 lines) or `crates/silt-server/src/projects.rs` beyond the cited lines, so how erase and purge treat a personal thread is not described.
- Whether `register_session` can be used for a thread whose checkout is a bare folder with no agent ever started was not tested; chats do exactly this, but through `acp_start`.
- How the hosted app would render a stream thread it holds (the server sees it as a private thread of the person) was not checked against `browse.rs`'s 35 routes.

## 5. The digest and the tools

### Takeaway
Almost every fact of the model-free digest is already computed for a view, most of it per thread with a workspace attached, and cheap because of ADR 0116's per-family `Digest`. Two facts are missing: how long something has waited (kept per run, never exposed), and schedules (nothing exists). The assistant's MCP server can be a second `silt_mcp::Backend` whose tools are thin wrappers over existing `Request`s.

### Cited Findings

| Fact | Computed by | Cost and scope |
|---|---|---|
| What runs, per thread | `summaries()` → `ThreadSummary.agent_state` (`shown_state`), `.background`, `.terminal`, `.machine`, `.location` — `crates/silt-daemon/src/views.rs:136-209`; `crates/silt-daemon/src/control.rs:535-557` | Reads `LoggedSummary` from each family's `Digest` when the family isn't held (`logged_summaries`, `views.rs:217`); carries `workspace` |
| What runs on other machines | `take_running_elsewhere(server, Vec<RunningElsewhere>)`, `elsewhere_of`, `shown_status` — `crates/silt-daemon/src/control.rs:430-533` | From the server's listing, every 3 s; per server |
| What waits on the person | `AgentStatus.permissions`, `.questions`, `.escalations`, `.sign_in` (`agent_status`) — `crates/silt-daemon/src/acp.rs:1894-1936`; `ThreadSummary.review` (an open MR into the person's thread) — `views.rs:144-154`; `Request::Approvals` (plugin calls) | In memory, per running thread |
| For how long | `lifecycle::Waits(HashMap<(Asked, u64), Instant>)`, read only when a wait ends, for the log (`waited(..)`, `LONG_WAIT`) — `crates/silt-daemon/src/acp/lifecycle.rs:259-287` | Not in `AgentStatus`, `AgentReport` or any view |
| What ended recently | `AgentRunRecord { agent, state, error, .., updated_ms }` in the store's `agent_runs`, written by `agent_changed` on each state change — `crates/silt-daemon/src/acp.rs:1503-1523`; `ThreadSummary.last_ms` | One row a thread; survives restarts |
| Open merge requests | `mr_list(None)` → `MrSummary`; `Digest.requests: Vec<(MergeRequest, MrSummary)>` — `crates/silt-daemon/src/views.rs:142`, `crates/silt-daemon/src/digest.rs:23-29` | From digests; no workspace field, resolve by target thread |
| Queued prompts | `Request::Queue { thread }`; store table `prompt_queue`; `AgentReport.queued` — `crates/silt-daemon/src/queue.rs:1-4`, `crates/silt-proto/src/lib.rs:1573-1575` | Per thread |
| Machines online | `Request::Devices` ("The person's devices, on the server"); `take_machines`, `machine_name` — `crates/silt-daemon/src/protocol.rs:1291`, `crates/silt-daemon/src/control.rs:456-473` | Needs a server; per server |
| Plan usage | `Usage::of(agent, cwd, off, refresh)`: asks the provider, kept `KEEP` 60 s (`KEEP_ANTIGRAVITY` 180 s), `WAIT` 10 s; `Request::AgentUsage { agent, thread, refresh }` — `crates/silt-daemon/src/usage.rs:16-70` | A network call when stale; off when `no_plan_usage()` (offline or switched off, `crates/silt-daemon/src/network.rs:41-55`); per agent and home, the home chosen by the workspace's env |
| Asks running | `asks_view()` → `Vec<AskView>`; kept in `asks.json` — `crates/silt-daemon/src/asks.rs:28-50`, `:802-804` | In memory |
| Schedules | Nothing | Missing |

- `Digest { log_len, threads: HashMap<ThreadId, ThreadDigest>, requests, graph }`, `DIGEST_FORMAT = 1`, stored as `family_digests`. — `crates/silt-daemon/src/digest.rs:19-41`, `crates/silt-store/migrations/20261123200738_family_digests.up.sql:4`
- ADR 0116: startup "loads threads, checkouts, sync states and digests, and no family"; families unload after 30 minutes unused or past `SILT_FAMILY_BUDGET_MB` (1024). — `docs/adr/0116-memory-that-follows-the-work.md` (Decision)
- Reading a thread's history (`HistoryRead`) names a family and loads it if it isn't held. — same ADR ("Families load when something names them")
- The existing MCP tools (25 names in `silt-mcp`, plus `silt_memory_search`, `silt_memory_read`, `silt_memory_write` and `silt_plugin_wait` and the plugins' own tools added by the CLI backend): `silt_history_read`, `silt_history_search`, `silt_thread_search`, `silt_file_history`, `silt_fork_read`, `silt_in_flight`, `silt_agents`, `silt_message`, `silt_askable`, `silt_ask`, `silt_ask_wait`, `silt_ask_stop`, `silt_ask_take`, `silt_escalate`, `silt_skills`, `silt_use_skill`, `silt_show`, the `silt_artifact*` family. — `crates/silt-mcp/src/lib.rs:78-407`, `crates/silt-cli/src/mcp.rs:254-284`
- Tool answers are capped at `MAX_OUTPUT` 64 KiB. — `crates/silt-mcp/src/lib.rs:11-12`

### Inferences

**An assistant tool list, each over an existing handler.** Names are placeholders.

| Tool | Wraps | Notes |
|---|---|---|
| `threads` (filter by state, project, text) | `Request::Threads` | Filter by `ThreadSummary.workspace` |
| `thread_read`, `thread_search` | `HistoryRead`, `HistorySearch` | Already allowed to scoped callers |
| `search` | `Search` + `scoped_results` | Already scoped |
| `stream_search`, `stream_read` | `HistorySearch`, `HistoryRead` on the stream's thread | No new handler |
| `changes` | `DiffStats`, `Diff` | Files' side |
| `merge_requests`, `merge_request` | `MrList`, `MrShow` | Filter by target thread |
| `waiting` | `AgentStatus` per thread, `Approvals`, `review` flags | Needs the "since" field |
| `inbox` | `Inbox` | Empty with no server (KQ6) |
| `machines` | `Devices` | Needs a server |
| `agents`, `usage` | `AcpAgents`, `AgentUsage` | `usage` may make a network call |
| `projects` | `Projects` | Filter by `project_workspace` |
| `memory_search`, `memory_read`, `memory_write` | `memory::read_indexed`, `write_new` on the workspace store; read-only on everywhere | As `memory_tool` does today |
| `start_thread` | `AcpStart` | Carried across sides; grant and preset cap |
| `prompt`, `queue`, `steer`, `stop` | `AcpPrompt`, `QueueAdd`, `AcpSteer`, `AcpStop`/`AcpCancel` | Grant |
| `set_thread_state`, rename | `ThreadState`; a title is `ConvOp::Title` | Grant |
| `answer_permission`, `approve_plan` | `AcpAnswer`, `AcpReply` | Grant; record as `auto` |
| `open_merge_request`, `decide_merge_request` | `MrCreate`, `MrApprove`, `MrDecline`, `MrRequestChanges` | Grants; files' side |
| `trash`, `restore` | `ThreadDelete`, `ThreadRestore` | Grant |
| `schedules`, `schedule_set`, `schedule_remove` | New | New requests |

- **The digest can be assembled in one turn of the agent's side without loading a family:** `summaries()` filtered to the workspace, `agent_runs` for "ended lately", `mr_list`, `asks_view`, the queue counts. Plan usage should be read from what is kept, never refreshed for a digest, to keep the digest free of network calls.
- **`summaries()` computes every thread and then filters;** for the assistant a workspace filter on the records before `logged_summaries` avoids folding other workspaces' digests.

### Gaps
- I did not time `summaries()` or `mr_list`; ADR 0034 has budgets for the hosted app's listing (`app.threads` < 100 ms) but I found none for the daemon's thread list.
- `ThreadSummary` has no field for a thread's title being renamed by a caller other than the agent; how rename is requested today was not traced (no `Request` variant is named for it).
- Whether `AgentUsage` can be answered from the kept value only, without a provider call, depends on `Usage::of`'s `refresh` and `off` arguments; I did not read past line 70.

## 6. Events and wake-ups

### Takeaway
The daemon knows every state change of an agent it runs at one choke point, `agent_changed` → `announce_agent`, and already hangs one model-free gate there (LAN pushes); turn ends, errors and exits also pass through `ask_turn_ended` and `ask_ended_early`, which is where a started thread's report is handed back. With no server there is no inbox at all, and nothing today marks who caused a change, so "the assistant's own actions must not wake it" has no existing hook.

### Cited Findings

**How the daemon learns a thread's state**
- ACP threads: `handle_acp` sets `run.state` on `Event::Ready` (Idle), `Working`, `TurnEnded` (Idle or AwaitingInput), `Failed` (error text), `Exited` (Stopped), `Started(Err)` (Error); `permission_asked` → `ask_person`. — `crates/silt-daemon/src/acp.rs:1972-2176`, `:288-292`
- After each event `acp_event` calls `agent_changed(thread)`, which calls `announce_agent(thread)`, updates the `agent_runs` row when agent, state or error changed, and announces `BusEvent::Threads`. — `crates/silt-daemon/src/acp.rs:1940-1970`, `:1491-1524`
- `announce_agent` computes `agent_status(thread)`, calls `self.lan.agent_changed(thread, status.as_ref())`, and sends `BusEvent::Agent { thread, status }` when a browser listens. — `crates/silt-daemon/src/bus.rs:42-48`
- At a turn's end: `ask_turn_ended(thread, &reason, stopped, said)`, then `next_prompt`, then `hand_over_reports(thread)`. — `crates/silt-daemon/src/acp.rs:2146-2157`
- Early ends call `ask_ended_early(thread, why)`: could not start, needs a sign-in, process exited. — `crates/silt-daemon/src/acp.rs:1984`, `:2102`, `:2172`
- Agents that do not say when they stop are ended by quiet: `end_quiet_own_turns` after `OWN_TURN_QUIET` (5 s), checked every tick; background commands are checked every `BACKGROUND_CHECK` (3 s). — `crates/silt-daemon/src/acp.rs:205-213`, `:2415-2494`
- Terminal agents: hooks arrive as `Request::Hook { event, input }` → `hook_asked`; turn marks are `ConvOp::Turn { session, mark: TurnMark::{PromptSubmitted, ToolStarted, ToolFinished, Stopped} }`; `shown_in_terminal` and `AgentReport.terminal` mark them. — `crates/silt-daemon/src/core.rs:1125-1127`, `crates/silt-log/src/delta.rs:379-382`, `:427-433`; `crates/silt-daemon/src/control.rs:548-557`; `crates/silt-proto/src/lib.rs:1592-1595`

**The existing local gate**
- `Lan::agent_changed(thread, status)` keeps `agents: HashMap<ThreadId, AgentState>`, returns when the state did not change, and otherwise pushes `notice(machine, status)` to paired phones: "when `thread`'s agent starts waiting on a permission or a plan, or stops with an error". — `crates/silt-daemon/src/lan/mod.rs:708-726`
- It sends Web Push from the machine itself, with a VAPID key of its own, `PUSH_TTL` 24 h. — `crates/silt-daemon/src/lan/push.rs:1-23`

**Waking an idle agent**
- `hand_over_reports(caller)`: when `asks.reports_waiting` holds the caller and its run is idle, `send_prompt(caller, "Silt", "The agents you asked reported back.", Given::default())`. A caller with no `AcpRun` (a terminal's agent) is dropped from the set: "A terminal's agent takes them after its next tool call, or with its next prompt." — `crates/silt-daemon/src/asks.rs:766-782`
- The report itself is stored with `store.add_agent_message(caller, asked, AgentMessageKind::Report, &report_message(ask), now_ms())`. — `crates/silt-daemon/src/asks.rs:761`
- Notes from Silt to a running agent: `tell_agent(thread, note)` steers when the agent takes steers, else queues in `auto.hand_back` and sends at the turn's end as one prompt by `"Silt"`. — `crates/silt-daemon/src/judges.rs:368-396`
- The prompt queue is in the store (`prompt_queue`), "so they outlive the agent and the daemon. The front one is sent when a turn ends." — `crates/silt-daemon/src/queue.rs:1-4`
- Issue #163 (open, M36): "A message for an idle agent is held until that agent's next prompt, which may never come." — GitHub issue #163

**The server's diff, and the inbox**
- `fn changes(before: &[AgentReport], after: &[AgentReport]) -> Vec<Change>` is a pure function: `Asks` when a new first permission id appears, `Planned` on entering `AwaitingInput`, `Finished` on Idle with `queued == 0` after Working or AwaitingPermission, `Errored` on entering Error. — `crates/silt-server/src/control.rs:492-514`
- Devices gone quiet are checked every `OFFLINE_CHECK` (15 s); `note_offline` tells the person once when a device with a busy agent goes offline. — `crates/silt-server/src/control.rs:516-553`
- The daemon reports every `HEARTBEAT` (30 s) and long-polls for commands (`POLL_WAIT` 25 s). — `crates/silt-daemon/src/control.rs:22-32`
- Notification kinds on the server: `permission`, `plan`, `errored`, `offline`, `finished`, `recovered`, `mr_opened`, `mr_approved`, `mr_declined`, `mr_changes_requested`, `comment`, `reply`, `mention`; each has a per-person `notify` setting (`notification_settings`), and `push_if_wanted` pushes. — `web/src/notifier.ts:14-28`, `crates/silt-server/src/inbox.rs:85-177`, `:234-241`, `:284-320`
- The daemon has no inbox of its own: "Notifications come from people on a server; a machine without one has none." `inbox(all)` only forwards each remote's `/v1/inbox`. — `crates/silt-daemon/src/core.rs:4056-4086`, `crates/silt-daemon/src/remote.rs:491-494`
- Issue #9 (open, M27): "Without a server, the Inbox stays empty after permissions, a plan, a review and a merge... Fill the Inbox from the daemon's own events when there's no server." — GitHub issue #9
- The browser polls the inbox every `POLL_MS` (15 s) and raises browser notifications while a tab is open. — `web/src/notifier.ts:1-12`

**Suppressing self-caused events: precedents**
- `AcpRun.stopped`: "The person stopped the agent and hasn't prompted it since: what it left running in the background doesn't get to start it again." `AcpRun.hush`: a command the person stopped has ended, so the agent going on about it is no news. `stopped_tasks`, `read_ended`: "the agent's later news of their end is no news". — `crates/silt-daemon/src/acp.rs:169-184`
- `ask_turn_ended` receives `stopped: bool` to tell a person's stop from the agent's own end. — `crates/silt-daemon/src/acp.rs:2147-2149`

### Inferences
- **The gate sits beside `self.lan.agent_changed` in `announce_agent`,** fed the same `(thread, Option<&AgentStatus>)`, plus a hook where merge request ops are applied (the daemon appends them in `forks.rs` and receives others' through sync) and where devices' online state changes. It can use the server's `changes` logic unchanged if that function moves to `silt-proto` (it takes only `AgentReport`s, which the daemon already builds in `agent_reports`, `crates/silt-daemon/src/control.rs:160`).
- **A daemon-local inbox is a prerequisite for "what it says goes in the inbox" on a machine with no server,** and is already wanted by issue #9. The same gate can fill it.
- **A new inbox kind is a server change too:** `NOTIFICATION_KINDS`, `title_of`, `KIND_LABEL` in the web UI, and the notifications table's `kind` column all enumerate kinds.
- **Terminal agents cannot be woken or answered by Silt** (`hand_over_reports` drops them; `AgentReport.terminal`: "nothing is passed on to it"), so the assistant's steer, answer and wake grants apply only to threads whose agent Silt runs over ACP. The digest can still report them.
- **Self-wake suppression needs an origin tag.** The simplest form matching the code's style: while a request runs under the assistant's authority, set a field on `Core` (as `self.scope` and `self.asked_server` are set around `self.request`), and have the gate record "caused by the assistant" for state changes that follow in that turn; plus a ledger of threads the assistant started (the `Asks` struct in `asks.json` is the pattern) so "a thread it started ended" is distinguishable from "it stopped a thread".
- **Coalescing has a ready pattern:** `STATUS_EVERY` and `PROGRESS_EVERY` throttle by `Instant`; a gate that batches events for a few seconds follows the same shape.

### Gaps
- I did not trace how a terminal agent's idle state is derived in `sessions.rs` (1,700 lines) beyond the hook entry point and the turn marks; ADR 0136 was not read.
- How merge request ops arriving by sync are surfaced on the daemon (the hook point for "a merge request was opened or decided") was not located; `BusEvent::Mrs` exists but I did not find its sender.
- `notices` (table from `20261021054212_notices.up.sql`) and `Core::notify` (`crates/silt-daemon/src/forks.rs:574`) were not read in detail.

## 7. Schedules

### Takeaway
There is no scheduler, cron parser or wall-clock timer anywhere in the daemon; every periodic job is a `drive_*` or `check_if_due` function called from the 300 ms tick and gated by a monotonic `Instant`. Schedules are new ground in three ways: they need wall-clock time and time zones, they need persistence, and they need a daemon that is running, which today is only guaranteed by an optional systemd unit or the desktop app.

### Cited Findings
- A search of `crates/` for `tokio::time::interval`, `sleep_until`, `interval_at`, `cron` and `schedul` finds: the server's `rooms.rs:150`, `:302` (`RECHECK`), `control.rs:523` (`OFFLINE_CHECK`), `lifecycle.rs:333` (`RETENTION_CHECK`); the daemon's `web.rs:916` (`BEAT` for sockets); the CLI's `recording.rs:239`, `:278`; and `silt_llm::Schedule`, which orders model loads and is not a timer. No cron or calendar code. — repository search; `crates/silt-llm/src/schedule.rs:28`
- The daemon's one timer: a spawned loop sleeps `TAIL_INTERVAL` (300 ms), or `IDLE_TICK` (2 s) when `Core::idle()`, and sends `Event::Tick` to each side. — `crates/silt-daemon/src/server.rs:24`, `:28`, `:205-216`
- `Core::idle()` is true only with no remotes, nothing pending, no ACP run, nothing draining and no live session. — `crates/silt-daemon/src/core.rs:2296-2304`
- What the agent's side does each tick: `drive_sync`, `lan.tick`, `drive_copilot_memory`, `updates.check_if_due`, `plugins::updates::check_if_due`, `drive_notes_settings`, `drive_control`, `end_quiet_own_turns`, `notice_ended_background`, `poll_sessions`, and tailing live transcripts. — `crates/silt-daemon/src/core.rs:2266-2294`
- What the files' side does: `drive_memory_threads`, watcher gauges, `drive_blob_fetches`, `drive_notes_settings`, `check_commits`, and rescans due. — `crates/silt-daemon/src/core.rs:2226-2262`
- The patterns for "at most every N":
  - a stored `Option<Instant>` compared with a constant: `MemoryThreads.last` and `EVERY` (60 s). — `crates/silt-daemon/src/memory_threads.rs:17-30`, `:50-53`
  - a map of last times: `last_listings` and `LISTING_INTERVAL`. — `crates/silt-daemon/src/sync.rs:135-137`
  - `self.pulse.due(name, interval)`. — `crates/silt-daemon/src/pulse.rs:301-312`
  - a mutex-held `checked.at` with `CHECK_EVERY`, gated by the network settings: `updates.check_if_due()`. — `crates/silt-daemon/src/updates.rs:54-68`
  - retry with backoff: `RETRY` 1 s to `RETRY_MAX` 30 s. — `crates/silt-daemon/src/control.rs:31-32`, `:73-84`
  - a one-off delay as a spawned sleep that sends an event back: `tokio::time::sleep(ESCALATE_WAIT)` → `Event::EscalationWaited`. — `crates/silt-daemon/src/judges.rs:433-437`
- All of these use `std::time::Instant` or `tokio::time::sleep`; wall-clock time is `now_ms()` and is used for records, not for timing. — the files above; `crates/silt-daemon/src/core.rs` (`now_ms`)
- A search of `crates/silt-daemon/src` for `suspend`, `slept`, `wall clock` finds only a comment on `BusEvent::Beat` about a phone that slept. — repository search; `crates/silt-daemon/src/protocol.rs:3390-3393`
- How the daemon is kept running:
  - `packaging/systemd/silt-daemon.service`: a user unit, `ExecStart=%h/.local/bin/silt daemon run`, `Restart=on-failure`, `WantedBy=default.target`: "Keeps Silt's daemon syncing while you are logged in, rather than only after the first `silt` command." — `packaging/systemd/silt-daemon.service`
  - ADR 0036: "A hook that finds no daemon starts one." — `docs/adr/0036-a-hook-starts-the-daemon.md` (Decision)
  - ADR 0064: the desktop app starts the daemon of every backend at launch; "A daemon that stops later isn't started again by the app, except the one the window shows." — `docs/adr/0064-the-desktop-app-starts-every-backend.md` (Decision)
  - "A daemon, started by any `silt` command or kept running by `packaging/systemd/silt-daemon.service`". — `docs/guide/agents.md:20`
  - `Request::RestartWhenIdle { exe }` and `UpdateWaiting` ("an installed update waits for agents to finish"). — `crates/silt-daemon/src/protocol.rs:73`, `:148`
- Persistence options in use today:
  - store tables with migrations in `crates/silt-store/migrations/` (46 migrations; the latest is `20261210204551_org_sync`), for example `prompt_queue`, `agent_messages`, `agent_runs`, `run_tokens`. — `crates/silt-store/migrations/`
  - JSON files in `$SILT_HOME` written atomically: `asks.json`, `judges.json`, `chats.json`, `memory.json`, `network.json`, `workspaces.json`, `agents-seen.json`, `reach/<thread>.json`. — `crates/silt-daemon/src/asks.rs:28`, `crates/silt-daemon/src/judges.rs:29`, `:149-153`, `crates/silt-daemon/src/chats.rs:13`, `crates/silt-agents/src/memory.rs:56`, `crates/silt-daemon/src/folders.rs:1-4`
- The migration rules: `sqlx migrate add -r <name>` from the crate directory, `SILT_STORE_DATABASE_URL` set to an absolute URL, then `cargo sqlx prepare --workspace -- --all-targets` and commit `.sqlx/`; never hand-write migration files. — `CLAUDE.md` (Rules)

### Inferences
- **A schedule check fits the existing shape:** a `drive_schedules()` call in `tick_agents`, gated to once every 30 or 60 seconds by an `Instant`, that compares each schedule's next fire (a wall-clock time stored with it) with `now_ms()`. It must be skipped unless `self.resident` (a hook's own process must never fire schedules).
- **Suspend and resume need a deliberate rule.** The tick's sleeps are monotonic, so after a suspend the first tick sees wall-clock time jump; a "next fire" stored as wall-clock time then reads as missed. The design's rule (run once if recent enough, else skip and say so) can be computed in that one comparison; nothing in the daemon detects sleep today, so "recent enough" must be defined against the stored time alone.
- **A `schedules` table in `silt-store` is the better fit than a JSON file** if fires must be recorded transactionally (last fired, last outcome) and survive a crash between "decided to fire" and "fired"; the JSON-file pattern loses running state on restart ("a daemon restart reads a running ask as stopped", `docs/research/orchestrator.md:68`). A table costs one reversible migration and a `.sqlx/` refresh.
- **A time zone library is a new dependency.** Nothing in the daemon computes local time for scheduling; whether `chrono-tz` or similar is already in the tree was not checked.
- **"Runs when nobody is there" has no guarantee on a laptop without the systemd unit:** a daemon started by a hook or the CLI lives until stopped, and nothing restarts it after a reboot except the unit or opening the desktop app. Settings should say whether this machine's daemon is one that stays.
- **An update can hold a scheduled run or be held by one:** `RestartWhenIdle` waits for "no agent works in this daemon"; an assistant session counts as work only if it is made to.

### Gaps
- I did not find documentation of the daemon's own behaviour across system sleep; the statement about monotonic time is general knowledge of `Instant`, not something the repository asserts.
- macOS (`launchd`) and Windows start-at-login packaging were not found under `packaging/`; only `systemd`, `Caddyfile`, `agent-sdk` and `claude-cloud` are there.
- Whether the daemon exits by itself when idle was not confirmed; I found `IDLE_TICK` (a slower tick), not an idle exit.

## 8. Entry points in the web UI and apps

### Takeaway
The palette is a 303-line component with a flat item list, a `>` prefix for commands only, and no streamed content; adding a `?` prefix is local to it, and `StreamingMarkdown` plus the bus's by-name `sample` stream are the parts that already render an answer as it arrives. The desktop app has no tray, global shortcut or notification code, and the CLI has no question command.

### Cited Findings
- `Palette` opens on `mod+k` or the `OPEN_PALETTE` window event (`openPalette()`), inside `<Dialog bare>`. — `web/src/components/Palette.tsx:31-45`, `web/src/palette.ts:3-7`
- `PaletteList` builds `Item { id, group, label, text, icon, dot, hint, preview, run }`; groups are `Start`, `Threads`, `In history, including before compaction`, and `Actions` / `This thread and everywhere`. — `web/src/components/Palette.tsx:17-28`, `:89-194`
- A leading `>` means commands only (`commandsOnly`); typing three or more characters searches everything through `api.search(asked, {})` after a 200 ms settle. — `web/src/components/Palette.tsx:66-78`
- The palette knows the thread on screen (`useMatch({ from: '/t/$id' })`) and its project, and offers "New thread in <project>", "Fork this thread with that prompt", "Queue it in this thread". — `web/src/components/Palette.tsx:61`, `:79-131`
- The sidebar's Search row opens the palette (`PaletteRow`). — `web/src/components/Palette.tsx:47-56`
- Global actions and keys are registered in `Layout.tsx` (`useGlobalActions`): `n` new thread, `c` new chat, `t` all threads, `p` projects, `g` graph, `m` merge requests, `i` inbox, `q` "What needs you" (`/needs-you`), `mod+shift+f` search. — `web/src/components/Layout.tsx:48-73`
- The phone's `TabBar` has four tabs: threads (`/`), merge requests (`/mrs`), inbox (`/inbox`), search (`/search`). — `web/src/components/Layout.tsx:107-124`
- Sizes: `Sidebar.tsx` 1,071 lines, `Composer.tsx` 659, `Inbox.tsx` 443, `Layout.tsx` 217, `shortcuts.ts` 169, `bus.ts` 413, `notifier.ts` 113. — `wc -l` on `web/src`
- Streamed agent text renders with `<StreamingMarkdown text={status.streaming} />`; finished text with `<Markdown>`. — `web/src/components/Agent.tsx:47`, `:597-612`
- The bus client (`web/src/bus.ts`) invalidates queries on `threads`, `thread`, `queue`, `files`, `inbox`, `mrs`, `agents`, `asks`, `approvals`, `appearance`, `lan`, `lagged`; `agent_text` is handled in `web/src/session.ts`. — `web/src/bus.ts:347-403`, `web/src/session.ts`
- The service worker only shows a push and opens its URL; a notification takes no reply. — `web/public/sw.js:1-21`
- Serving modes are told apart by a meta tag: `hosted()` (`silt-served-by` = `server`), `onLan()` (`lan`). — `web/src/served.ts:23-31`
- The workspace switcher's choices: all, each server, local, and saved workspaces once `workspaces.data.saved`. In the hosted app the workspaces query is disabled (`enabled: !hosted()`). — `web/src/components/WorkspaceSwitcher.tsx:79-161`
- A relayed question already streams to the hosted app: `run_command` spawns `stream_progress`, which forwards `BusEvent::Sample` text to the server with `remote.command_progress(id, &text)` at most every `PROGRESS_EVERY` (300 ms). — `crates/silt-daemon/src/control.rs:259-292`, `:370-425`
- Every `RemoteCommand` is bound to a thread (`command.thread`), and `checked` refuses a thread homed at another server. `RemoteCommand` has 22 variants; none asks a question outside an artifact's `Sample`. — `crates/silt-daemon/src/control.rs:298-361`
- `api.generated.ts` is generated from `protocol.rs` and a test fails while it is out of date. — `crates/silt-daemon/src/protocol.rs:3458`, `:3805-3815`
- Desktop app: plugins are `tauri_plugin_single_instance` and `tauri_plugin_deep_link`; a search of `crates/silt-desktop/src` for `tray` and `shortcut` finds nothing. — `crates/silt-desktop/src/main.rs:299-305`, `crates/silt-desktop/Cargo.toml:34-35`
- Open issues for the desktop app's missing parts: #83 (tray icon with the Needs you count), #88 (native notifications), #60 (Windows tray and notifications), #111 (macOS dmg, deep links, notifications). — GitHub issues
- The CLI's top-level commands (`crates/silt-cli/src/main.rs:39-462`): `run`, `chat`, `track`, `import`, `send`, `resume`, `fork`, `pull`, `revert`, `record`, `mr`, `visibility`, `auth`, `thread`, `inbox`, `lan`, `org`, `project`, `model`, `workspace`, `access`, `credential`, `plugin`, `approvals`, `approve`, `design`, `theme`, `log`, `diff`, `search`, `open`, `history`, `comment`, `comments`, `in-flight`, `blame`, `server`, `sync`, `update`, `daemon`, `agent`, `hook`, `reference`, `mcp`, `sandbox-init`, `sandbox-run`. There is no `ask`. — `crates/silt-cli/src/main.rs:39-462`
- A new command must appear in `docs/reference/cli.md`, which a test regenerates and checks; the docs site fails when a doc names a command the reference lacks. — `CLAUDE.md` (Generated files, Pitfalls)
- The working agreement: "UI work starts with mockups... one for each new or changed screen and state: empty, loading, error and full... light and dark, and phone width." — `CLAUDE.md` (Working agreement 3); `docs/contributing.md:128`

### Inferences
- **A `?` prefix is a three-line branch next to `commandsOnly`,** but the palette's body is a list of `Item`s; a streamed answer needs a second body mode (answer pane with `StreamingMarkdown`, action cards, "Start a thread instead"). That is new layout inside `PaletteList`, not a new item kind.
- **Streaming to the palette can copy `sample`:** a bus event keyed by a question id rather than a thread, so the palette does not need to subscribe to a thread topic. If the stream is a thread, `AgentText` keyed by the stream's thread id also works and reuses `session.ts`.
- **Both serving modes:** the hosted app can render the stream as a thread it holds, through the same `silt_proto::view::HistoryEntry` pages. Asking from the hosted app needs a relayed command. Binding it to the stream's thread id lets `checked`'s existing "that thread doesn't sync with this server" test apply unchanged; otherwise `ControlCommand` needs a thread-less form. A new `RemoteCommand` variant and a matching `Capabilities` flag are wire changes.
- **The hosted app has no workspaces (`enabled: !hosted()`),** so "the ask box names whose assistant it asks" reduces there to the server the app is served by, which is one org.
- **A phone tab is a fifth `Tab`** in `TabBar`; whether five fit is a design question for the mockups.
- **Push replies are not possible with the current service worker;** answering from a notification means opening the app at the stream.

### Gaps
- I did not read `Sidebar.tsx`, `Composer.tsx`, `Inbox.tsx` or `ThreadView.tsx` in full; their sizes and the components named above are what I can cite.
- Whether Tauri's global-shortcut plugin works under the app's WebKitGTK build on Wayland was not checked; the repository has no code for it.
- The server-side handling of `command_progress` and how the hosted app shows it was not read.

## 9. Constraints to respect

### Takeaway
None of the standing invariants forbids the assistant, but four shape it: the wire format rule makes at least one `PROTOCOL` bump unavoidable; untrusted peer content means everything the assistant reads from threads is hostile input; the vendor-terms precedent was implemented as scattered special cases that were then removed, so no adapter-level hook exists for "may start with nobody prompting"; and the offline and Local only switches must each gate the assistant's model.

### Cited Findings
- **Capture without a daemon (ADR 0018, 0036).** "ADR 0018's invariant stands: recording is correct with no daemon." `Core.resident` distinguishes "the daemon, which holds every family and watches its checkouts" from "a hook or wrapper holding only its own family". — `docs/adr/0036-a-hook-starts-the-daemon.md` (Decision); `crates/silt-daemon/src/core.rs:458-462`
- Features that already require the daemon: asks (`escalate`: "only an agent Silt runs asks the person this way"), plugins ("only a run Silt started reaches its workspace's plugins"), `silt_show`. The MCP backend falls back to the store for some tools ("the store itself, as hooks capture without one (ADR 0018)"). — `crates/silt-daemon/src/judges.rs:402-404`, `crates/silt-cli/src/mcp.rs:95-126`
- **The protocol version.** `PROTOCOL = 31`; the doc comment lists what each bump was for, including policy fields (21, 22) and the memory projects (26). `CHANGELOG.md` must carry the same number. — `crates/silt-proto/src/lib.rs:33-45`, `CHANGELOG.md:12`
- Changelog entries go in `changes/`, one file each (ADR 0148). — `CLAUDE.md` (Working agreement 4)
- **Untrusted peer content (ADR 0016).** "Deltas come from possibly hostile peers. Writes to disk go through `silt_checkout::is_writable`, and ids are checked before they become file names or arguments." Memory "never comes from another person: memory goes into prompts, so someone else's is untrusted input". — `CLAUDE.md` (Pitfalls); `docs/adr/0137-agents-memory-follows-the-person.md` (Decision)
- The files' side's actor is "derived from the machine's own... not from the thread's, which anyone who reads the thread knows and could claim it from (ADR 0016)". — `docs/adr/0169-the-agents-side-never-waits-on-the-files-side.md` (Decision)
- **Vendor terms (ADR 0156, 0157).** ADR 0156 named three features that "start `agy` without a direct human prompt": `silt_ask`, plan-usage polling, and Auto's judge, and disabled each with a special case in `asks.rs`, `usage.rs` (`Provider::for_agent("agy")` returning `None`) and `judges.rs` (`set_judge`, `judge_for`). ADR 0157 removed all three a day later after Google rewrote Clause 6 to permit "calling it as a tool or subagent from another harness, using the Antigravity CLI in headless mode". — `docs/adr/0156-no-automated-antigravity-on-personal-sign-ins.md`, `docs/adr/0157-re-enable-antigravity-asks-usage-and-auto-judge.md`
- ADR 0157 keeps one check: `"modelProvider": "gemini"` in `antigravity-cli/settings.json` "so API-key mode still skips plan-usage polling". — `docs/adr/0157-re-enable-antigravity-asks-usage-and-auto-judge.md` (Decision)
- The `Agent` trait has no method about unattended use; its methods are `id`, `command`, `display_name`, `native`, `reader`, `capture`, `session_ids`, `transcript`, `discover`, `on_disk`, `snapshot`, `restore`, `translate`, `launch`, `bypass_flag`, `sandbox_support`, `homes` and others of that kind. — `crates/silt-agents/src/lib.rs:369-442`
- **Performance budgets (ADR 0034).** `daemon.startup` < 100 ms "from spawning the daemon to its first answer, holding every fixture"; `record.hook` p95 ≤ 20 ms; `record.hook_daemonless` p95 ≤ 50 ms; `web.thread` shown < 100 ms. The gate checks them. — `docs/adr/0034-performance-budgets.md:31-38`, `:50-58`
- **Memory (ADR 0116).** "The store is the truth, and what the daemon holds of it is a cache... a digest of every family, the families in use"; families unload after 30 minutes or past `SILT_FAMILY_BUDGET_MB`. — `docs/adr/0116-memory-that-follows-the-work.md` (Decision)
- **Local only workspaces (ADR 0092).** `Policy.local_only`: "Nothing Silt holds of its threads leaves this machine, and only local models answer: no server, `local`, and Claude Code on a local model only." `check_model(&choice, on_local_model)` enforces it at start; a Local only workspace's history tools read their own project unless `wide_history`. — `crates/silt-workspace/src/policy.rs:123-131`, `:570`, `:296-298`
- The `local` agent is `registry::LOCAL_AGENT = "local"`, built with `registry::local_agent(&silt_exe())`, and gets `local_env(token)` (the daemon's gateway). — `crates/silt-acp/src/registry.rs:451-460`, `crates/silt-daemon/src/acp.rs:596`, `:1030-1032`
- Open issues on `local` bear on it as the assistant's model: #559 ("`local` drops the model's reasoning between tool calls"), #558 ("`local` can't compact inside a turn, so a long tool loop overflows the context"). — GitHub issues #559, #558 (M31)
- **Telemetry and the offline switch (ADR 0134).** "Every connection Silt makes on its own is listed in `network.md`, with what it carries and how to turn it off; a new one isn't added without its entry there and its switch." `Allowed { offline, update_checks, plan_usage, agent_registry }` is read "where each connection is about to start"; "A file that can't be read counts as offline." — `docs/adr/0134-no-telemetry-and-an-offline-switch.md` (Decision); `crates/silt-daemon/src/network.rs:41-55`
- **Mockups first.** — `CLAUDE.md` (Working agreement 3)
- **Decisions.** A significant decision or a reversal is a new ADR, its number claimed on the issue first (`scripts/adr-number.sh claim <issue>`). — `CLAUDE.md` (Working agreement 7)
- **Generated files and site checks** that an assistant feature will trip: `web/src/api.generated.ts`, `docs/reference/cli.md`, `.sqlx/`, and the docs site's `PAGES` list for a new guide page. — `CLAUDE.md` (Generated files, Pitfalls)

### Inferences
- **The assistant may require the daemon** without breaking ADR 0018, as asks do, provided nothing in the capture step depends on it. Its code should check `self.resident` wherever it would act by itself.
- **At least one `PROTOCOL` bump is needed,** and several changes can share it: the new reserved projects, an `assistant` field on the org's `Policy`, any new `MrOp` or `Author` variant, any new `RemoteCommand` variant or `Capabilities` flag, a new inbox kind. Shipping them in separate releases means separate bumps, each asking people to "update every machine and the server together".
- **"May this agent be started with nobody prompting" belongs on the `Agent` trait** (or beside `sandbox_support`), answered per agent and sign-in, for example `fn unattended(&self, home, env) -> Unattended { Allowed, AllowedWithApiKey, NotAllowed(reason) }`, with the Antigravity `modelProvider` check as its first real implementation. ADR 0156 shows the cost of not having it: three call sites and four web files changed twice in two days.
- **Event and schedule wakes are model calls Silt makes on its own.** By ADR 0134's rule they need an entry in `network.md` and a switch, and should read as off when `Allowed.offline` is set, unless the assistant's agent is `local`.
- **In a Local only workspace the assistant's agent must be `local` or Claude Code on a local model,** by `check_model`; and its stream and memory must have `Home::Local`, which `workspace_home` already returns for a workspace with no server.
- **An always-present feature must not load families at start-up or in the digest:** the digest should read `Digest`s and `agent_runs` only, and the stream's family should unload like any other.
- **Hostile text reaches the assistant through three doors:** thread histories it reads, memories written after reading them, and merge request titles and summaries from other people's forks. None of these is marked as untrusted in `HistoryEntry` beyond `origin` (`own`, `inherited`, `upstream`).

### Gaps
- `docs/guide/network.md` was not read; I rely on ADR 0134's description of it.
- I did not check Anthropic's, OpenAI's or GitHub's terms in the repository's research notes for unattended use; only the Antigravity ADRs were read.
- Whether `daemon.startup`'s 100 ms budget has headroom for loading a schedules table and assistant settings was not measured.

## 10. Related open issues and milestones

### Takeaway
The overlap is concentrated in M36 (16 open issues), which holds the four issues the orchestrator note already names plus the wake-up issue; outside it, the local inbox (#9), the warm judge (#253), the desktop tray and notifications (#83, #88, #60, #111) and the memory family follow-ups (#296) are each a part of the assistant under another name. No open issue mentions an assistant, an orchestrator or schedules for the person.

### Cited Findings
Open milestones and their open issue counts, from `gh api 'repos/urcra/silt/milestones?state=open'`: M18 Performance (23), M21 Desktop app (12), M22 Capture you can rely on (10), M25 macOS (10), M26 Claude Code cloud sessions (4), M27 The standard agent workspace (14), M28 Windows (16), M29 Workspaces (3), M31 Local models (24), M32 Sandboxed agents and plugins (21), M35 Plugin marketplace (5), M36 Agents ask other agents (16), M37 Computer use (27). `ROADMAP.md` lists M18, M27, M29, M31 and M36 under Now.

**M36: Agents ask other agents** (all open; from the search API with the milestone filter):
- #55 Ask an agent on another machine. Needs a remote start; the assistant's step 4.
- #77 Make agents on other machines in the same project visible and reachable.
- #163 Wake an idle agent when a message arrives for it. The same mechanism as waking the assistant.
- #22 An asked thread shows as a plain fork on other machines and in the hosted app. The missing synced record.
- #89 Take over on an asked thread.
- #86 Show what an ask cost on its card. A started-work card needs the same.
- #84 Show the agents working in a project in the web UI.
- #80 Mount a review ask's own checkout read-only in Silt's sandbox. A narrowed sandbox, as the assistant's session needs.
- #75 Let a person ask another agent for a second opinion from the UI. A person-initiated ask with no calling thread.
- #66 Deliver messages to ACP agents mid-turn.
- #162 The permission card for `silt_ask` should name the agent, model, mode and place.
- #161 Tell other agents when an agent leaves the project.
- #164 Writes by one thread to a shared clone are credited to the person.
- #63 Crashed agents stay listed as present for 12 hours.
- #61 Check `silt_ask` with real agents.
- #59 Attribute edits when two hookless agents work in one clone at once.

**Outside M36:**
- #128 (M27) Attachments, model choice and another device in the New thread composer. Starting a thread on another device.
- #9 (M27) Inbox stays empty without a server. "Fill the Inbox from the daemon's own events when there's no server"; cites ADR 0046.
- #129 (M27) Command palette search issues: stale query, late history hits, Enter starts a thread. Touches the palette the assistant enters through.
- #188 (no milestone) Command palette lists keys a view has taken over.
- #253 (no milestone) Keep Auto's judge ready per thread, so a check only waits on the model. The warm utility session.
- #255 (no milestone) Auto's check for agents run in a terminal. The same limit as answering terminal agents' permissions.
- #280 (no milestone) A memory viewer, and agents' memory shared across agents and machines. The tracking issue for ADR 0137; lists the `silt_memory_*` tools.
- #296 (no milestone) Memory families: merge duplicate threads, show a memory's history, follow a moved folder. Open edges of the store pattern the assistant would copy.
- #83 (M21) Desktop app: a tray icon with the Needs you count and a menu of waiting threads.
- #88 (M21) Desktop app: native notifications for the inbox and waiting agents.
- #60 (M28) Desktop app on Windows: tray and notifications from every backend.
- #111 (M25) Build the desktop app as a macOS dmg, with deep links and notifications.
- #52 (no milestone) Phones on the network: hide what a phone can't do, listen on IPv6, choose what pushes. Per-kind push settings for the LAN gate.
- #559, #558 (M31) `local` drops reasoning between tool calls; `local` can't compact inside a turn. Limits of `local` as the assistant's model.
- #612, #613 (no milestone) Terminal UI: permission asks, new threads and forks; keymap and command line. Another surface that would want the ask box.
- #314 (no milestone) A scheduled check that verifies newer ACP agent versions. A CI schedule, not a product one; listed only because it matched "schedule".
- #582 (no milestone) Split the daemon so the agent's side never waits on the files' side. The tracking issue for ADR 0169.

Searches that returned nothing relevant: `orchestrat`, `global shortcut`, `cron` (only #314), `assistant` (only `local` issues and flaky tests).

### Inferences
- **Several assistant parts can land as closures of existing issues:** the shared session with a kept-warm option closes #253; the local gate and inbox close #9 and feed #83 and #88; wake-on-event closes #163; the synced ledger closes #22.
- **The assistant has no milestone.** By the working agreement it needs issues with labels and a milestone before work starts, and an ADR whose number is claimed on the issue.

### Gaps
- The search API returns at most 30 items a query by default and I read only the first 8 or 9 lines of each result; issues that match only in their body may be missing.
- I read the bodies of #253, #9, #163 and #280 only; the one-line descriptions of the others come from their titles.
- Closed issues and merged pull requests were not searched.

## 11. Risks and unknowns the design must answer, and a dependency order

### Takeaway
The two findings that most change the design are that "a session with only Silt's tools" is not enforceable by the judge's mechanism outside Silt's sandbox, and that a workspace has no identity another machine can recognise. Everything else is buildable from existing parts in the order below.

### Cited Findings
Each risk cites the section whose findings it rests on.

**Risks and unknowns**
1. **Confinement of the assistant's own session.** The judge restricts by rejecting permission requests only (KQ1); an unsandboxed agent reads whatever it can open and can reach the main socket with the person's authority (KQ2). Silt's sandbox exists on Linux and macOS only. The design must say: sandbox always and refuse where there is none; or allow only agents with a real "no built-in tools" switch (Claude Code today); or accept a weaker guarantee on Windows. — KQ1, KQ2
2. **Workspace identity across machines.** `WorkspaceId` is a local slug; a pulled family has no workspace pin; several workspaces may share a server (KQ4). The stream's and the memory's project names need a key both machines derive the same way, and the first version (one machine) can defer this only if the name chosen now does not have to change later.
3. **The request count is 270, and the "pure crate" placement is not available.** The classification belongs beside `Request` in `silt-daemon`, with its vocabulary in `silt-workspace`; `Request::needs()` is the template and the first draft (KQ2).
4. **Workspace filtering is thin.** Only `find_thread`, `Search` and `InFlight` honour `self.scope` today (KQ2). Every list view the assistant reads needs a daemon-side filter, and each is a place to leak another workspace's data.
5. **Token kinds.** A thread's run token must never pass as the assistant's (KQ2).
6. **Two reversals need attribution that the log lacks.** `MrOp::Approved` and `Request::AcpAnswer` record no actor (KQ3). A new `MrOp` or `Author` variant is a wire change; an `auto`-style record covers permission answers without one.
7. **An old server may drop the org's `assistant` policy** (KQ3).
8. **The stream on two machines.** One thread written by two daemons needs the memory threads' "never leased" rule, and each machine registers its own session in it (KQ4). Which machine made the thread first is the same race ADR 0137 solved with adopt-or-create.
9. **The memory everywhere is shared by every workspace by design,** and the MCP memory tools take no token (KQ4). "The assistant never writes there" is enforceable only in its own tools.
10. **Terminal agents are out of reach:** no wake, no answer, no steer (KQ6). The digest should say which threads these are.
11. **No local inbox** (KQ6, issue #9): with no server the assistant has nowhere to speak but the stream and LAN pushes.
12. **Self-wake loops.** Nothing tags an action's origin (KQ6).
13. **Schedules need wall-clock time, a time zone, persistence and a daemon that stays up;** none exists (KQ7). What "recent enough" means after sleep is undefined.
14. **Unattended starts and vendor terms.** There is no per-agent answer in code (KQ9); ADR 0156/0157 show it can change within a day.
15. **Cost of a wake.** Each wake starts an agent process ("a second or two", issue #253) and sends the session's fixed budget; nothing is kept warm (KQ1). Caps on wakes an hour and a plan-usage mark depend on `AgentUsage`, which is a provider call that the offline switch turns off (KQ5, KQ9).
16. **`local` as the assistant's model** has open limits on long tool loops (#558, #559), and a Local only workspace allows nothing else but Claude Code on a local model (KQ9).
17. **Hostile text** in histories, memories and merge request summaries is not marked (KQ9).
18. **Protocol bumps.** Several parts change the wire; batching them matters (KQ9).
19. **The hosted app** has no workspaces and reaches a machine only through thread-bound `RemoteCommand`s (KQ8).
20. **Mockups come before any UI code,** for the palette answer, the sidebar place, the phone tab, the grants settings with their warnings, the schedules list, and each one's empty, loading, error and full states (KQ8).

**A dependency order**

Step A, with no user-visible change, each useful alone:
1. Extract the utility session from `judges.rs` (and `ask_agent`): start, sandbox, set model and mode, prompt, a permission-policy function, collect or stream, stop. Move the judge and the probe onto it. Optionally keep one warm (closes #253).
2. Decide confinement (risk 1): an assistant sandbox profile with an empty reach, and the per-agent tool switch where one exists.
3. `Class`, `Grant` and `AssistantPolicy` in `silt-workspace`; `Request::class()` in `silt-daemon`, exhaustive, with tests like `needs.rs`'s.
4. The assistant authority: a token kind, a listener or wrapper, `self.scope`-style workspace filtering applied to every read the class allows.

Step B, "Ask" on one machine:
5. Mockups for the palette answer and the stream's place.
6. The new reserved project names in `silt-types`, `silt-git`, the daemon's and server's special cases, and the `PROTOCOL` bump (shared with step 3's policy field).
7. The stream thread: folder, unleased checkout, a daemon-registered `acp::Acp` session, records for each exchange.
8. The workspace memory store on the ADR 0137 machinery.
9. The model-free digest from `summaries`, `agent_runs`, `mr_list`, `asks_view`, with a new "waiting since" field.
10. The assistant MCP backend with the read tools; the palette's `?` mode with a streamed answer; the same view through `silt_proto::view` for the hosted app's read-only rendering.

Step C, "Act":
11. Grant enforcement at the authority boundary, with Ask first parked as approvals.
12. The action tools: start, prompt, steer, stop, per-person state, trash.
13. Attribution: `auto`-style records for permission answers; the MR approval variant (second wire change unless batched into step 6).
14. A ledger of what the assistant started.

Step D, "Speak first":
15. The local gate beside `Lan::agent_changed`, with the origin tag; the daemon-local inbox (closes #9); the new inbox kind on the server.
16. `Agent::unattended` and the `network.md` entry and switch.
17. The `schedules` table and migration, `drive_schedules` in the tick, the missed-fire rule, Settings.

Step E, several machines: the relayed question (`RemoteCommand`, capability), schedules reported in the heartbeat, and the orchestrator note's parts 1 to 3.

### Inferences
- Steps 1 and 3 are independent and can start at once; step 2 is a decision that blocks 4 and 10.
- Step 6 is the first step that asks every machine and server to update together; putting the policy field, the reserved names and the MR attribution variant behind the same bump avoids two more.
- The first version's promise ("one machine is enough") holds through step D without any server change except the inbox kind and the policy field, provided risk 2's naming is settled before step 6.

### Gaps
- No effort estimates were made; "small" and "invasive" above are judgements from call-site counts, not measured work.
- The order assumes the decisions in `docs/research/orchestrator.md` ("Decided so far") stand; a different answer to risk 1 or 2 would reorder steps 2, 4 and 6.

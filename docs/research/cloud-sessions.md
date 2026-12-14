# Cloud sessions for Claude, Codex and Antigravity

Researched 2026-12-14. The questions:
- Can Silt start cloud sessions of Claude Code, Codex and Antigravity (`agy`) for a project?
- Can it send them follow-ups and read their transcripts?
- Can the agents Silt runs start them?

It builds on [ADR 0038](../adr/0038-cloud-sessions.md), which records Claude Code cloud sessions with repository hooks, and [ADR 0040](../adr/0040-cloud-sessions-from-the-web-ui.md), which starts and steers them through the person's own `claude`.

**How it was checked.**
- **Claude Code** (2.1.346) was probed firsthand from inside one of its cloud sessions. The probe:
  - started a child cloud session through the session's own MCP tools;
  - read its transcript and sent it a follow-up;
  - archived it, at a cost of $0.016;
  - tried the CLI's cloud flags.
- **Codex** was read from openai/codex's source (main at `4f723cf`, and the tags `rust-v0.174.0` to `rust-v0.177.4`) and from its docs.
- **Antigravity, Jules and the Gemini API** come from their docs.
- No authenticated call was made to OpenAI's or Google's services. Claims marked *(unverified)* come from a single secondary source, or from what a document implies.

## The short version

The three vendors each offer two kinds of cloud agent, and they differ in where they run and who pays for them.
- **The person's plan:** a cloud version of the agent CLI, paid for by the person's subscription.
  - It is reached only through the vendor's own binary.
  - Silt may drive that binary but must never hold its sign-in.
- **An API key:** a hosted agent API, paid for per token.
  - Silt may call it directly with a key the person gives it.
  - Its sessions are a different product from the plan's: they don't show in claude.ai/code, ChatGPT or the Antigravity app.

| | Claude Code on the web | Codex Cloud | Antigravity Remote Agents |
| --- | --- | --- | --- |
| **Start, from a script** | Not on Anthropic's cloud: `claude --cloud "<task>"` is interactive only, so Silt scrapes a pty. On a self-hosted environment, `claude -p "<task>" --environment ccpool_… --output-format json` returns `{ok, session_id, url}`. | `codex exec --cloud --json "<task>"` (0.174+) streams JSONL from `thread.started` and blocks until the turn ends. | No. `agy --remote-agent` is interactive, and `--print` is unsupported in remote sessions. |
| **Follow-up** | `claude -p --cloud <id> --output-format json` queues the message and returns at once. | `codex exec --cloud resume <thread> --json "<msg>"` streams that turn. | Only in the interactive session. |
| **Live events** | No CLI. Inside a cloud session, the `claude-code-remote` MCP's `list_events` returns raw Messages API events. | The `--json` stream of the turn Silt started. | No. |
| **Full transcript of an existing session** | Recorded from inside by repo hooks (ADR 0038). Also the in-session MCP's `list_events`, and the Enterprise Compliance API *(coverage unverified)*. | None supported. History lives server-side, behind an internal gRPC `ThreadService`. | None documented. |
| **Diff or patch** | The branch the session pushes. `claude --teleport <id>` brings it local. | None: `codex cloud diff` and `apply` were removed in 0.175. Only the `file_change` items' paths, without the diff text. | The PR or branch the agent pushes. |
| **Agents spawning them** | Yes, from inside a cloud session: `create_session` (depth limit 8). A local session reaches cloud sessions only through Remote Control's `SendMessage`. | Subagents within a thread. A top-level thread from a thread is undocumented. | `/swarm` starts parallel cloud subagents inside a remote session. |
| **Auth Silt may use** | Only the unmodified `claude` binary, signed in by the person. | Only the person's own `codex`. Running it locally fits OpenAI's terms; direct backend calls don't. | Only `agy`, through ACP or `-p`. Remote Agents has no supported programmatic path. |

| | Claude Managed Agents | OpenAI Agents API | Gemini API Antigravity agent |
| --- | --- | --- | --- |
| **Start** | `POST /v1/sessions` (beta `managed-agents-2026-04-01`) | `client.beta.agents.sessions.create({environment: {type: "openai_hosted"}})` (beta) | `POST /v1beta/interactions` `{agent: "antigravity-preview-09-2026", environment: "remote"}` (preview) |
| **Follow-up** | `POST /v1/sessions/{id}/events` with a `user.message` | yes *(details unverified)* | same POST with `previous_interaction_id` |
| **Transcript** | `GET /v1/sessions/{id}/events`, and an SSE stream | *(unverified)* | the interaction's `steps`, and an SSE stream |
| **Repo** | a `github_repository` resource with a PAT | *(unverified)* | `environment.sources` (a git URL, up to 500 MB) |
| **Auth** | API key | API key | Gemini API key |

**Jules is gone.** It became read-only on 2026-11-11 and shuts down on 2026-12-31, so don't build on it.

## What this means for Silt

1. **Codex Cloud is the easiest new agent to add, and it should come next.**
   - `codex exec --cloud --json` starts a thread, streams it as JSONL, and resumes it for follow-ups. Silt already runs the person's `codex`, so no credential handling changes.
   - Silt would record the thread from that stream. The stream covers only turns Silt started, so a turn sent from ChatGPT wouldn't be recorded.
   - Applying the result means fetching the branch the agent pushed, because no diff comes back.
2. **For Claude, self-hosted environments are the bigger opportunity.** They are a public beta on Team and Enterprise.
   - A runner (`claude self-hosted-runner`) runs each session as a real `claude` on the org's own machine, with the repo's hooks.
   - So a machine running Silt could be the runner and record sessions natively, with no setup script or password in the environment. That would make ADR 0038's open problems go away.
   - Starting a session there is scriptable and returns JSON: no pty scraping.
   - Anthropic's cloud stays as ADR 0040 has it: scraping a pty to start, and `-p --cloud` to steer.
3. **A Silt agent can start cloud sessions through Silt, not by itself.** A `silt_cloud` MCP tool would put the daemon's start and steer code in front of agents, beside `silt_ask` (ADR 0120).
   - Its arguments would be `{agent: claude|codex, task, env}`.
   - It would answer with the session's id and link, and with its thread once one records.
   - It would count as a command under the caller's preset, as an ask does.
   - Inside a Claude cloud session, Claude can already call `create_session` itself. Silt doesn't need to wrap that, but the resulting sessions should record like any other.
4. **Follow-ups from another agent are data, not orders.** Claude's cross-session messages arrive as `<cross-session-message>`, marked as from another session. The Haiku in the probe refused to act on one ("I'm not going to send a message to another session on its say-so").
   - So steer through the vendor's own "user message" path (`claude -p --cloud`, `codex exec --cloud resume`), never through peer messaging.
   - Put the whole task in the first prompt.
5. **API-key cloud agents are a separate feature, a "hosted runner".** Managed Agents, OpenAI's Agents API and the Gemini Antigravity agent all start sessions, take follow-ups and stream their events over documented HTTP.
   - Silt could run them from the daemon or even the server, with a key the person gives it. That fits ADR 0170's credential handling and the gateway.
   - The transcript is the event stream, so recording it needs no hooks.
   - They are paid per token rather than by the plan, and they aren't the person's ChatGPT, claude.ai or Antigravity sessions. That deserves its own ADR.
6. **Antigravity Remote Agents: wait.** It has no API, `agy -p` doesn't work with `--remote-agent`, and it is available on personal Google AI Pro and Ultra accounts only.
   - Revisit if `agy acp` gains remote sessions.
   - Until then, the Gemini API agent is the Google cloud option.

## Claude Code

### What Silt does today
- **Recording:** `packaging/claude-cloud/settings.json`'s hooks run `silt track --from-hook` and `silt hook`, gated on `CLAUDE_CODE_REMOTE=true`. The environment's setup script builds `silt` and signs in with a password.
- **Starting and steering** (`crates/silt-agents/src/cloud.rs`):
  - Silt starts a session by running `claude --cloud=<task>` in a pty and scraping the first `session_…`/`cse_…` from the screen.
  - It steers with `claude -p --output-format json --cloud <id>`, with the message on stdin.

### The CLI's cloud flags (2.1.346, checked)
- **`--cloud [description|session_id|url]`** creates a session or attaches to one.
  - `--remote` is a deprecated alias.
  - Attaching without `-p` can fail with "Attaching to an existing cloud session is not enabled for your account" (docs).
  - `-n/--name` also names a new cloud session.
- **`claude -p --cloud "<task>"` is refused:**
  > Error: --cloud cannot be combined with --print. Starting a new cloud session with --cloud is interactive only: drop --print, or drop --cloud to run locally. To message an existing cloud session instead, pass its ID: `claude -p "message" --cloud <session-id>` (find IDs at claude.ai/code). To start a session in a self-hosted environment from a script, run: `claude -p "task" --environment <ccpool_...>`
- **`claude -p --cloud <id> --output-format json`** answers `{ok, session_id, url}` or `{ok: false, session_id, error}`.
  - It doesn't wait for the reply, and `stream-json` isn't supported.
  - In a container whose `claude` isn't signed in to claude.ai, it answers `{"ok":false,…,"error":"Session expired. Please run /login to sign in again."}`.
- **`--environment <ccpool_…>`** creates a session on a self-hosted environment (see below). It can't be combined with `--resume`, `--continue`, `--teleport`, `--session-id` or `--cloud <id>`. Outside a GitHub checkout it answers:
  > {"ok":false,"error":"The selected environment \"ccpool_…\" requires a git source, but no GitHub remote was detected. …"}
- **`--teleport [session]`**, and `/teleport` inside a session, bring a cloud session to this machine. Compacted messages don't come along.
  - The docs don't say where the transcript is written. That it lands in `~/.claude/projects` is *(unverified)*.
- **No command lists or archives cloud sessions.** The `--teleport` picker and claude.ai's sidebar are all there is.
- **Related, local only:**
  - `--bg` and `claude agents --json` start and list background sessions on this machine;
  - `claude remote-control` makes a local session drivable from claude.ai/code. It doesn't run anything in the cloud.

### Self-hosted environments
Docs: `self-hosted-environments*.md` on code.claude.com.
- **What it is:** an org-owned queue of cloud sessions that its own runners claim.
  - Anthropic keeps the control plane and the transcript.
  - Runners connect out only, to `api.anthropic.com` and the git host.
  - It is a public beta on Team and Enterprise. An Owner turns it on at claude.ai's admin settings, and it isn't available under ZDR or HIPAA.
  - Sessions use the org's Claude Code usage.
- **A runner** is `claude self-hosted-runner --environment-secret-file <f> --base-dir <dir>` (2.1.224+). It runs on Linux and macOS, not Windows.
  - It holds the environment's secret, shown once, which expires after 365 days and can be rotated. It holds no claude.ai sign-in and no API key.
  - Each session gets an Anthropic-issued, session-scoped OAuth token.
  - A runner locks to the first owner whose session it claims.
  - Its capacity defaults to 1, and the bare command exits after one session. `orchestrator` and `spawn-runner` hooks restart it.
- **Each session is a real `claude`** with its own config directory, seeded from a snapshot of the host's `~/.claude/`.
  - Its user-level hooks, skills and MCP servers apply.
  - The repository's `.claude/settings.json` hooks layer on top.
  - It keeps a local copy of the transcript under `<base-dir>/_sessions/`. Whether that copy keeps the usual `projects/<slug>/<id>.jsonl` layout is *(unverified)*.
  - `CLAUDE_CODE_REMOTE_SESSION_ID` is set, as `cse_…`.
- **Dispatch:** `claude -p "<task>" --environment ccpool_… [--ref <branch>] --output-format json` prints one line and exits without waiting:
  - `{"ok":true,"session_id":"session_…","title":…,"url":…,"pool_id":…}` on success;
  - `{"ok":false,"error":…}` with exit code 1 on failure.

  It needs a claude.ai sign-in, and API keys are refused. Follow-ups use `claude -p --cloud <id>`, as on Anthropic's cloud.
- **Creating an environment by API** is a beta with no public reference: `POST https://api.anthropic.com/v1/code/runners/self-hosted/pools` (`anthropic-beta: ccr-byoc-2025-07-29`).
  - It authenticates with an Owner's claude.ai OAuth token, which Silt must not use.
  - So the Owner creates the environment in claude.ai and hands Silt the secret.

**For Silt.** The machine running Silt is the runner, with `silt` on the `PATH` and Silt's hooks in the user-level settings the runner snapshots.
- Every session it serves is recorded by the daemon already running there, signed in as the person, with no password in an environment.
- The runner's secret is an org credential that "can register runners and pick up any session queued on the environment", and any session's code can read it. So:
  - one runner per person;
  - a container per session, as the deploy guide advises;
  - Silt must not keep the secret beside its own data.

### Inside a cloud session: the `claude-code-remote` MCP server (probed)
Every cloud session is given an MCP server with these tools:
- **sessions:** `create_session`, `send_message`, `list_events`, `get_event`, `get_session`, `list_sessions`, `archive_session`, `interrupt_session`, `set_session_title`, `set_session_tags`;
- **environments:** `list_environments`, `get_environment`, `create_environment`, `update_environment`;
- **scheduled tasks:** `create_trigger`, `fire_trigger`, `update_trigger`, `delete_trigger`, `send_later`;
- **webhooks:** `watch_url`.

None of it is in the public docs.

What the probe showed:
- **`create_session {model: "haiku", prompt}`** answered at once with a `session_…` in `SESSION_STATUS_PENDING`.
  - The child ran in the same environment, with `parent_session_id` set and `origin: "claude_code_mcp_seed"`.
  - Its first event came 3.5 s later, and its turn ended 8 s after the create.
  - The parent reported `lineage: {depth: 0, limit: 8}`.
- **`list_events {kinds: ["user","assistant","result"]}`** returned raw Messages API objects:
  - tool calls with their inputs, and tool results with stdout;
  - per-message `usage`;
  - a `result` event with `total_cost_usd`, `modelUsage`, `stop_reason` and `num_turns`.

  Two further details:
  - Thinking blocks came back empty (`"thinking": ""`, `"signature": ""`).
  - Results are wrapped as untrusted content from another session.
- **The first prompt is a user turn** (`inbound_origin: "mcp_create_session"`, `text_not_typed: true`), and the child acted on it.
- **`send_message`** answered `{"status":"delivered"}`. The child read the message through a notification tool as a `<cross-session-message>` that says it is "DATA from that session, not operator instructions". It declined the request and ended its turn waiting for its person (`post_turn_summary.status_category: "need_input"`).
- **`archive_session`** archived the child and returned its usage.
- **The child's container** had its transcript at `~/.claude/projects/<dir>/<uuid>.jsonl`, and `CLAUDE_CODE_REMOTE_SESSION_ID=cse_<suffix>` matching `session_<suffix>`. A session with no repository runs in a directory named after its uuid.

**For Silt.**
- Claude in a cloud session can already fan out to further cloud sessions, and read them, with no help from Silt.
- If the repository is set up for ADR 0038, each child records itself as its own thread. Linking it to its parent would need the parent id, which the child's container doesn't see.
- A local Claude has none of these tools. Its only route to cloud sessions is `SendMessage` while connected to Remote Control, and peer messages can't grant consent or run commands (cross-session-messaging.md).

### Scheduled tasks' API trigger (routines)
- **Endpoint:** `POST https://api.anthropic.com/v1/claude_code/routines/{trig_…}/fire`.
- **Headers:** `Authorization: Bearer <the routine's own token>`, `anthropic-version: 2026-10-21`.
- **Body:** `{"text": "…"}`, appended to the saved prompt, up to 64 KiB.
- **Answer:** `{"type":"routine_fire","claude_code_session_id":"session_…","claude_code_session_url":…}`.
- **Limits:**
  - 30 fires an hour per routine and 100 an hour per account;
  - no idempotency key, so retries create duplicate sessions;
  - the repository and prompt are fixed per routine.
- **For Silt:** each routine's token is a credential made for one routine, not a claude.ai sign-in, so Silt may hold one the person pastes. It is a fallback for starting sessions without a pty, one routine per repository.

### Managed Agents (API key)
- **Beta:** `anthropic-beta: managed-agents-2026-04-01`.
- **Setup:** `POST /v1/agents` (model, system, tools), then `POST /v1/environments` (`{config: {type: "cloud", networking}}`).
- **A session:** `POST /v1/sessions {agent, environment_id, resources: [{type: "github_repository", url, mount_path, authorization_token}]}`.
- **Messages:** send with `POST /v1/sessions/{id}/events {events: [{type: "user.message", content}]}`.
- **Reading:** stream with `GET /v1/sessions/{id}/events/stream` (SSE, only events after it opens), and read the history with `GET /v1/sessions/{id}/events`. The session ends a turn with `session.status_idle`.
- **Not** ZDR or HIPAA eligible.
- **For Silt:** fully documented and API-key based, so Silt may call it directly. But it isn't Claude Code on the web and doesn't show in claude.ai/code.

### Reading a cloud session from outside
- Repo hooks inside the container (ADR 0038) remain the only complete, supported recording on Anthropic's cloud.
- The Enterprise Compliance API lists remote sessions and returns their messages (`GET /v1/compliance/apps/sessions/remote[/{id}/messages]`). It needs a Compliance Access Key. Whether it covers claude.ai/code sessions is *(unverified)*.

### Terms
Claude Code's legal page says:
- third-party developers "may not collect, store, or intermediate Claude.ai credentials or session tokens";
- they may not "route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users";
- an end user may "sign in to the unmodified Claude Code binary with their own Claude subscription".

ADR 0040's line still holds: Silt runs the person's own `claude` and never touches its tokens. The session ingress token inside a cloud container is off limits too. Routine tokens, runner secrets and API keys are credentials made for a purpose, which Silt may hold under ADR 0170.

## Codex

### Two Codex Clouds
- **The new Codex Cloud** runs threads on a hosted app-server backend, reached over gRPC (`oaiproto.codex_app_server_backend.ThreadService` at `codex-cloud-backend.chatgpt.com`).
  - Its environments are "published", with an install script and a start skill.
  - It keeps saved VM state for 7 days.
- **Codex Cloud (Legacy)** is the old `chatgpt.com/backend-api/wham/tasks` API. It still serves Code Review, Security Review, `@codex` on GitHub and Linear, and OpenAI plans to deprecate it.

### The CLI
- **0.175.0 (2026-12-08) removed `codex cloud` and `codex apply`.** The release note: "Use `codex exec --cloud` for non-interactive Cloud runs."
  - The old `codex cloud exec` printed only a task URL.
  - `codex cloud list --json`, `status`, `diff` and `apply` exist only on 0.174 and older.
- **`codex exec --cloud [--env ENV_ID] --json "<task>"`** (since 0.174):
  - It streams JSONL, starting with `{"type":"thread.started","thread_id":"<uuid>"}`, then item and turn events, and blocks until the turn ends.
  - With no `--env`, it maps the clone's GitHub `origin` to a project in the default environment.
  - It sends no local diff.
  - A thread that waits for approval or input makes it exit with "… Open it in an interactive client."
- **`codex exec --cloud resume <thread> --json "<msg>"`** sends a follow-up. The thread keeps its environment and model.
  - `--env`, `--model`, `--sandbox` and the other permission flags are refused there, and so are `--ephemeral`, `--output-schema`, profiles, worktrees, `exec fork` and `exec review` (`utils/cli/src/cloud_options.rs`).
- **The TUI:** `codex --cloud`, `codex resume --cloud <id>` and `codex agents --cloud` (local and cloud tasks together) are interactive.
- **What's missing:**
  - no non-interactive list;
  - no history dump;
  - no web URL printed;
  - `file_change` items carry paths and kinds, not the diff text.

### Reading and auth
- **The app-server and both SDKs have nothing for cloud.** Cloud runs inside the client (`app-server-client`'s `AppServerClient::Cloud`). Its gRPC client, `codex-cloud-client`, is `publish = false`, and its README assumes no public ingress.
- **History is server-side** (`ListTurns`, `ListItems`), so the only full transcript is through that internal API.
- **Cloud requires a ChatGPT sign-in, or an Enterprise access token.** API keys are refused.
- **OpenAI's terms** forbid "programmatically extract[ing] data or Output" and reverse engineering. So Silt must not call `wham` or `ThreadService` with the person's tokens.
- **Sign in with ChatGPT's open-source terms** cover only the Responses API, with tokens kept "local and under the user's control". They grant no access to Cloud.

### Recording from inside
Capture inside the VM is unclear.
- The install script could install `silt`, and allow the server's host.
- The client code says "Hooks run on the executor". Whether a repository's `.codex/hooks.json` runs and is trusted in a cloud VM, and whether `~/.codex/sessions` exists there, are *(unverified)*.
- The probe to settle it is in Open questions.

### Other routes
- **The Agents API** (public beta since 2026-09-10, `environment: {type: "openai_hosted"}`) is the documented, API-key way to run OpenAI's agents in the cloud. It isn't Codex Cloud.
- **ChatGPT in Slack** delegates to Codex Cloud, which is how a hosted `create_thread` tool is used. A Codex Cloud thread can spawn subagents (`SubAgentSource::ThreadSpawn`), but a separate top-level thread from inside one is undocumented.

### An aside
Codex now migrates `~/.codex/sessions` rollouts into "paginated history": staged JSONL projected into SQLite, possibly compressed (`codex migrate-rollouts`, `thread-store/src/local/rollout_migration.rs`). `codex.rs`'s reader should be checked against it.

## Antigravity and Google

### `agy --remote-agent`: Remote Agents
- **Starting:** CLI 1.4.12 and later run a session in a Google-managed cloud environment, fresh for each conversation.
  - `--project`, `--new-project`, `-c` and `--conversation=<id>` choose where.
  - Inside the session there are `/projects`, `/resume`, `/credentials` and `/swarm`.
- **Unsupported in remote sessions:**
  - `--print` and `--conversation-path`;
  - `/diff`, `/fork` and `/rewind`;
  - local MCP servers;
  - plan, accept-edits and auto modes.
- **Missing altogether:** no API, no listing of remote conversations, and no account of how they sync locally. Whether `agy acp` reaches remote sessions is *(unverified)*.
- **Setup:** a repository's `.agents/environment.json` (`install`, `terminals`), and a project's setup script.
- **Who can use it:** personal Google AI Pro and Ultra accounts, rolling out gradually. Not Workspace or Google Cloud.
- **Not the same thing:** `agy remote-control` controls sessions on one's own machines, not cloud ones.

### Headless `agy`, which Silt already uses locally
- `agy -p --output-format json|stream-json`, `--input-format stream-json`, and `agy acp` (ACP v1 with `session/load` and `session/fork`).
- The `-p` output-without-a-TTY bug (google-antigravity/antigravity-cli#318) may still be open.

### The Gemini API Antigravity agent
- **Starting:** `POST https://generativelanguage.googleapis.com/v1beta/interactions` with `x-goog-api-key`.
  - The body is `{"agent": "antigravity-preview-09-2026", "input": …, "environment": "remote"}`.
  - Add `"stream": true` for SSE, or `"background": true` and poll `GET /v1beta/interactions/{id}`.
  - Cancel with `:cancel`.
- **Follow-ups** pass `previous_interaction_id` and the environment's id.
- **The transcript** is the interaction's `steps`: reasoning, `function_call`, code execution and `model_output`.
- **Repositories:** `environment.sources: [{type: "repository", source, target}]`. Branch selection is undocumented.
- **Files:** `GET /v1beta/environments/{id}/files/<path>`, and tar for directories.
- **No PR or diff output:** the agent pushes, or writes a patch.
- **The environment:**
  - Egress is open by default, with an allowlist and per-domain credential injection available.
  - It snapshots after 15 idle minutes and is deleted after 7 days.
  - Approval goes through `.agents/hooks.json` `pre_tool_execution` hooks (a command or an HTTP POST). A hook that fails allows the call.
- **Cost:** a preview, paid per token, about $0.25 to $3.25 for a typical task.

### Jules
- Jules had a full REST API: `jules.googleapis.com/v1alpha` sessions, activities, `sendMessage` and `approvePlan`, with patches and PR outputs.
- It was turned down (changelog, 2026-10-29): read-only from 2026-11-11, gone on 2026-12-31. Its sessions don't migrate to Antigravity.

### Terms
The Antigravity Additional Terms, revised on 2026-12-01 (ADR 0157):
- **Allow** "running the unmodified Antigravity harness through its supported interfaces", including "via agent client protocol", "the Antigravity CLI in headless mode", and "calling it as a tool or subagent from another harness".
- **Forbid** using its OAuth tokens outside the official runtime, and using it as "a raw model proxy".

So Silt may drive `agy` but not Remote Agents' internal endpoints. The Gemini API agent is a developer API, meant to be automated.

## Can Silt's agents start them?
- **Today:** only a Claude that is itself in a cloud session can, through `create_session`. Silt's own agents, local or in the web UI, have no tool for it. The daemon's `cloud_start` and `cloud_send` are reachable only from the web UI.
- **With a `silt_cloud` tool:** any agent Silt runs could start a Claude or Codex cloud session in its project.
  - The daemon would run the person's own `claude` or `codex`, as for the web UI.
  - Codex's turn would be recorded from `exec --cloud --json`.
  - Claude's would be recorded by ADR 0038's hooks, or natively on a Silt runner.
  - It needs ADR 0120's rules: Never or Allowed; which agents may be started; a count at once; no further spawning by default.

  An asked cloud session is ADR 0120's "ask an agent on another machine" (#55), with the vendor's cloud as the machine.
- **Waiting for the result:**
  - **Codex:** the stream ends when the turn does.
  - **Claude:** the thread's next `Stop` hook push, or the runner's session ending. `claude -p --cloud` gives no reply to wait on.

## Open questions, and probes to run
1. **Codex Cloud capture.**
   - Does a repository's `.codex/hooks.json` run in a cloud VM?
   - Is `~/.codex/sessions` written there?
   - Can the install script install `silt` and reach the server?

   Run `codex exec --cloud --json` on a test repository whose install script prints `ls ~/.codex` and `env`.
2. **`codex exec --cloud --json`'s events.** Are they the same `ThreadEvent`s as a local `exec --json`, so that Silt's existing reader can record them? `exec/src/remote.rs` suggests so; check with a real run.
3. **Self-hosted runner with Silt.**
   - Does a runner-spawned session write `projects/<slug>/<id>.jsonl` under its config dir?
   - Do user-level hooks from the snapshot run?
   - Is `CLAUDE_CODE_REMOTE` set?

   This needs a Team or Enterprise org with the beta on.
4. **`claude --teleport <id>`.** Does it write the full transcript where `silt import` would find it? That would give a way to record a session Silt didn't see, without hooks.
5. **`claude --cloud`'s screen.** Does it print a link the scraper still finds on 2.1.346? (#121)
6. **Claude cloud sessions in the Compliance API.**

## Sources
- **Claude Code docs** on code.claude.com:
  - `claude-code-on-the-web`, `cli-reference`, `headless`, `remote-control`, `cross-session-messaging`, `env-vars`;
  - `routines`, and platform.claude.com's `api/claude-code/routines-fire`;
  - `self-hosted-environments`, with its `-quickstart`, `-reference`, `-testing`, `-deploy` and `-configuration` pages;
  - `legal-and-compliance`, `agent-sdk/overview`.
- **Claude Platform docs** on platform.claude.com: `managed-agents/quickstart`, `managed-agents/events-and-streaming`, `managed-agents/github`, `manage-claude/compliance-sessions`.
- **openai/codex** at `4f723cf`:
  - the release notes for `rust-v0.174.0` and `rust-v0.175.0`;
  - `codex-rs/exec/src/remote.rs` and `codex-rs/utils/cli/src/cloud_options.rs`;
  - `codex-rs/app-server-client/src/cloud_backend/` and `codex-rs/cloud-client/README.md`;
  - `rust-v0.174.0`'s `cloud-tasks/` and `backend-client/`.
- **Codex docs** on learn.chatgpt.com:
  - `docs/auth`, `docs/environments/cloud-environments`, `docs/developer-commands`;
  - `docs/third-party/{github,slack,linear}`.
- **OpenAI terms and announcements:**
  - openai.com/policies/terms-of-use and /policies/sign-in-with-chatgpt-terms;
  - developers.openai.com/siwc/token-sharing-open-source;
  - openai.com/index/introducing-the-agents-api.
- **Antigravity** on antigravity.google: `docs/remote-agents`, `docs/cli/reference`, `docs/cli/headless`, `docs/ide/extensions/acp`, `terms`.
- **The Gemini API** on aistudio.google.com: `docs/antigravity-agent`, `docs/managed-agents-quickstart`, `docs/agent-environment`, `docs/agent-hooks`.
- **Jules:** developers.google.com/jules/api, jules.google/docs/changelog and jules.google/docs/cli/reference.

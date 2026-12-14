# 0218: Starting and steering Codex Cloud threads from the web UI

- Status: proposed
- Date: 2026-12-14
- Builds on: [ADR 0040](0040-cloud-sessions-from-the-web-ui.md) (Claude Code cloud sessions from the web UI), [ADR 0038](0038-cloud-sessions.md), [ADR 0007](0007-agent-session-capture.md) (people keep their own agent CLI), [ADR 0016](0016-untrusted-peer-content.md)

## Context
ADR 0040 starts and steers Claude Code cloud sessions through the person's own `claude`. Codex now has the same thing, and a better interface for it (docs/research/cloud-sessions.md, checked against openai/codex `rust-v0.177.4`):
- **`codex exec --cloud [--env ENV_ID] --json "<task>"`** (0.174+) starts a thread on OpenAI's cloud and streams JSONL until its turn ends. The stream is the same `ThreadEvent`s a local `codex exec --json` prints: `exec/src/remote.rs` hands both to `EventProcessorWithJsonOutput`. It begins with `{"type":"thread.started","thread_id":"<uuid>"}`, then `turn.started`, `item.*` events and `turn.completed` or `turn.failed`.
- **Without `--env`,** Codex maps the clone's `origin` to a project, and only a `github.com` origin maps (`app-server-client/src/cloud_backend/cloud_project.rs`).
- **`codex exec --cloud resume <uuid> --json "<msg>"`** sends a follow-up and streams that turn. The thread keeps its environment and model: `--env`, `--model` and the permission flags are refused (`utils/cli/src/cloud_options.rs`).
- **A prompt of `-` is read from stdin,** for a start and for a resume.
- **Failures are `Error: …` on stderr and exit code 1:**
  - no ChatGPT sign-in ("Sign in with ChatGPT and reopen Codex to use Cloud.");
  - an API key or an unsupported account;
  - a thread that stops for approval or input ("Cloud thread <id> is waiting for approval or user input. Open it in an interactive client to continue.", `exec/src/lib.rs`).

  A turn that fails, such as on a usage limit, ends with `turn.failed`.
- **What's missing:**
  - the stream doesn't carry the prompt it was given;
  - no diff or patch comes back, and `file_change` items carry paths only;
  - no web link is printed;
  - turns sent from ChatGPT or Slack aren't in it.

The terms ("What the terms allow" in the research) let Silt run the person's unmodified `codex`, signed in through OpenAI's own flow, for work the person starts. They forbid holding or reusing that sign-in, calling the cloud's internal API, and training on what comes back.

## Decision
**The daemon runs the person's own `codex`.** Silt never reads `~/.codex/auth.json` or any other Codex credential. Starting and steering use only the commands above, from the daemon's own API: the hosted app and other people on a shared server can't start or steer one on someone's machine.

**Starting: "Cloud" on a new thread, with a choice of agent.** Under Cloud, New thread offers each installed agent that has a cloud: Claude Code (ADR 0040) and Codex. For Codex it also takes an optional saved environment's id.
- **The command:** `codex exec --cloud [--env <id>] --json -` in the project's clone, with the task on stdin, so a task that starts with `-` can't be taken for a flag.
- **Before it runs,** Silt checks the clone has a `github.com` origin when no environment is given, and says so plainly if not, rather than leaving it to Codex.
- **A failure before `thread.started`** fails the start, with Codex's own message: not signed in with ChatGPT, an unsupported account, an unknown environment.

**Recording: a session whose transcript Silt writes.** The thread is recorded like any session of the `codex` agent, with the Codex Cloud thread's id as the session's id. Its transcript is a file of the daemon's own, `$SILT_HOME/cloud/codex/<thread>.jsonl`, never in Codex's folders.
- **What goes in:** each line Codex prints, as printed. Before each turn's events, Silt writes the prompt it sent as `{"type":"silt.user_message","text":…}`, since the stream doesn't carry it. When `codex` exits with an error, Silt writes it as `{"type":"silt.exited","error":…}`.
- **The reader:** Codex's reader reads these lines beside rollout lines, as their `type`s don't overlap.
  - `agent_message` reads as the assistant's text, and `reasoning` as thinking.
  - `command_execution` reads as an `exec_command` call with its output.
  - `file_change` reads as an `apply_patch` call naming its paths, `mcp_tool_call` as a call to its tool, and `web_search` as a search.
  - `todo_list` reads as the plan.
  - `turn.started` opens a turn.
  - `turn.completed`, `turn.failed` and `silt.exited` end it. A failure or exit is shown as the turn's last text, with Codex's reason, as Claude's API errors are; a notice of Silt's would open a turn.
- **The daemon tails the file** as it tails any transcript, so capture, sync, search and history are the ones every session has.
- **Where it lives:** the thread is made when `thread.started` arrives, in a managed checkout of the clone at its `HEAD`. The agent works in the cloud, so nothing edits the checkout. A thread in the clone itself would take the person's own edits during a turn for the agent's.
- **Code:** the thread's code is where it started. The agent's changes come back only as the branch it pushes, which the UI and the guide say.

**The thread knows it runs in its agent's cloud.** A new conversation op, `ConvOp::CloudThread { session }`, says the session runs in its agent's own cloud, under the session's own id. Every replica and the hosted app can then show the thread as a cloud thread.
- It doesn't name the vendor, so other agents whose cloud threads are named by their session id can use it too.
- Claude's `ConvOp::CloudSession` stays as it is, as claude.ai names its session apart from the transcript's.
- The id is checked like any peer content (ADR 0016): `session` is a `SessionRef`, whose id is checked before it becomes an argument. A Codex thread id must also parse as a UUID before it is passed to `codex`.
- This changes the wire format, so it bumps `PROTOCOL` to 33.

**Watching: the thread is the view.** The thread page shows a Codex cloud thread's panel: what it runs on, its id, that its changes come back as a pushed branch, and how to continue it in an interactive client. It has no link, since Codex prints none. The cloud sessions list names each launch's agent.

**Steering: the thread's composer.** On a Codex cloud thread, the composer sends a follow-up rather than starting a local agent: `codex exec --cloud --json resume <uuid> -`, with the message on stdin and no `--model` or `--env`, recorded into the same transcript as the next turn. It has no agent, model or permission pickers, as the thread keeps its own.
- **One turn at a time:** the composer waits while a turn streams, and a send while one runs is refused.
- **Only the machine recording the session sends,** as only it holds the transcript the turn is written to. Elsewhere the box says which machine to send from.

**Stopping, never retrying.**
- **A thread waiting for approval or input:** its last text says to open it in an interactive client, `codex resume --cloud <id>`. Silt never answers for the person.
- **A usage limit or any failed turn:** the turn ends with Codex's message, and nothing is sent again by itself.
- **The daemon stopping** ends the `codex` it ran. The thread runs on in the cloud, and the transcript ends where the stream did.

## Consequences
- A Codex Cloud thread can be started, watched, followed up and searched in Silt, with no credentials beyond the person's own `codex` sign-in.
- Unlike Claude's (ADR 0040), it records with no setup in the repository, and from the first event: the stream is the transcript.
- What happens outside Silt's turns isn't recorded: turns sent from ChatGPT or Slack, and the agent's work after an approval given in another client. Capture from inside the cloud VM is #888.
- The work comes back as a branch, not as the thread's code. Fetching it, or opening a pull request from it, is up to the person.
- Old machines and servers can't read `CloudThread`, so every machine and the server update together.
- A Codex release that changes the events changes what's read, but not whether it records: unknown events read as other entries, as rollout lines do.

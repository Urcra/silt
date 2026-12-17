# 0216: Antigravity Remote Agents started through the person's own `agy`

- Status: proposed
- Date: 2026-12-14
- Builds on: [ADR 0040](0040-cloud-sessions-from-the-web-ui.md) (starting cloud sessions from the web UI through the person's own CLI), [ADR 0125](0125-antigravity-resumes-from-its-own-store.md) (Silt's Antigravity adapter), [ADR 0157](0157-re-enable-antigravity-asks-usage-and-auto-judge.md) (the Antigravity terms Silt works under)

## Context
Antigravity Remote Agents run `agy` conversations in a Google-managed cloud environment. They need CLI 1.4.12 or later, and a personal Google AI Pro or Ultra account. Google is rolling them out gradually. The research behind this is in docs/research/cloud-sessions.md.

What Antigravity documents:
- **Starting:** `agy --remote-agent [--project=<name or id>|--new-project]` opens a remote session. With no project, it opens in the machine's own project, `CLI Project (<hostname>)`, which agy creates on its first remote run.
- **The first prompt:** `-i`/`--prompt-interactive "<task>"` runs a first prompt and continues the session. `--print` is unsupported in remote sessions, and there is no API.
- **Continuing:** `agy --remote-agent --conversation=<id>` resumes a conversation.
- **The status line:** a `statusLine` command gets the session's state as JSON on stdin whenever it changes. The JSON includes `conversation_id`, empty until the first conversation starts, `agent_state` and `tool_confirmation_pending`.
- **Settings for one run:** `--settings '<json>'` overrides settings for that session only and is never written to disk.
- **What keeps running:** remote agents "keep working on long-running tasks even when you close your browser, put your laptop to sleep".
- **Permissions:** a remote session's default preset is "Always proceed". "Request review" asks before sensitive operations.

The terms (ADR 0157) permit "running the unmodified Antigravity harness through its supported interfaces", in a list that starts with "such as". They forbid using its tokens outside the runtime, a raw model proxy, and pooling entitlements.

What the docs don't say, and nothing here could try, as it needs an eligible account (#888):
- whether `statusLine` runs, and fills `conversation_id`, in a remote session;
- whether a remote conversation keeps running once the local `agy` that started it exits;
- what agy shows to an account that isn't eligible.

## Decision
**The daemon runs the person's own `agy`, in a pseudo-terminal it owns,** as it runs `claude --cloud` (ADR 0040). The command is `agy --remote-agent [--project=<p>|--new-project] --settings <json> --prompt-interactive=<task>`, in the project's clone.
- The task is joined to its flag, so a task starting with `-` isn't taken for one.
- Only the person's click in the web UI starts one, on their own daemon and sign-in. The hosted app can't, and neither can another person on a shared server.
- Silt never reads agy's tokens or settings. The run gets no `--gemini_dir` overlay either: local MCP servers don't reach remote sessions.

**The conversation's id comes from a status line, not the screen.** `--settings` gives that run alone a `statusLine` command, `silt agy-status <file>`, so the person's `settings.json` is never touched.
- `silt agy-status` appends to the file a line holding only `conversation_id`, `agent_state` and `tool_confirmation_pending`. The person's email, quota and the rest of agy's JSON aren't written down.
- The daemon reads the file. The start has succeeded once a conversation is named in any state but `initializing` or `authenticating`: agy names one only when it starts, and `-i` starts it with the task.
- The id is checked like any id from outside before it becomes an argument.
- The screen is read only to show its last lines when a start fails: agy exited, reported `error`, or named no conversation within 90 seconds.

**Once the conversation is named, the daemon ends agy.** The docs say a remote agent goes on without the device, so the conversation should run on in the cloud *(unverified, #888)*. If #888 finds it stops, the daemon should keep the pty until the first turn's `agent_state` goes back to `idle`.

**Silt never writes to agy's terminal,** so it never answers a prompt for the person.
- When agy is asking to allow a tool as Silt lets go, the launch says so.
- It points the person to `agy --remote-agent --conversation=<id>` to answer it.

**The launch is shown, not recorded.** New thread's **Cloud** gains a choice between Claude Code and Antigravity. An Antigravity launch is listed under **Cloud sessions** with:
- its conversation id;
- its project;
- **Continue in your terminal:** `agy --remote-agent --conversation=<id>`, with a copy button.

No transcript of a remote conversation is reachable today, so Silt says it can't record one yet. Recording from inside the VM is #888's probe.

**A launch says whose cloud it ran in** (`CloudLaunch.agent`). Its `url` becomes optional, as Silt knows no web address for a remote conversation, and it gains `resume` and `project`. These are the daemon's web API, not the sync protocol, so `PROTOCOL` doesn't change.

## Consequences
- A person can hand a task to Antigravity's cloud from Silt's web UI with their own `agy` and sign-in, and continue it in their terminal, the Antigravity app or the web.
- Silt depends on documented behaviour only: the flags, `--settings` and the status line's JSON. Nothing depends on how agy draws its screen.
- Three things stay unverified until someone runs #888 on an eligible account: the status line in remote sessions, the conversation outliving agy, and what an ineligible account sees. If the status line doesn't run there, every start fails after 90 seconds, showing agy's screen. The guide says so.
- Remote conversations aren't threads. Search, fork and merge requests don't reach them until recording does.
- A Windows status line runs with `cmd /c`, and Silt quotes the paths it hands over only where needed. That is untested on a real agy.

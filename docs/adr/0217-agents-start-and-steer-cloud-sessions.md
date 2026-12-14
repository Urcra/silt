# 0217: Agents start and steer cloud sessions, with the person's approval

- Status: proposed
- Date: 2026-12-14
- Builds on: [ADR 0040](0040-cloud-sessions-from-the-web-ui.md) (the daemon starts and steers cloud sessions through the person's own `claude`), [ADR 0120](0120-agents-ask-other-agents.md) (agents ask other agents, ruled per workspace), [ADR 0090](0090-agents-aware-of-each-other.md) (messages between agents, handed over after a tool call or with a prompt), [ADR 0038](0038-cloud-sessions.md) (a cloud session records itself into a thread)

## Context
Only the web UI reaches the daemon's `cloud_start` and `cloud_send` (ADR 0040), and only a Claude that is itself in a cloud session can start more, with its own `create_session`. Agents Silt runs locally have no way to hand a whole task to a vendor's cloud, as `silt_ask` hands one to a local agent.

[docs/research/cloud-sessions.md](../research/cloud-sessions.md) read the vendors' terms for this ("What the terms allow"). An agent starting or steering cloud sessions is grey: low risk when the person approves each call, higher when it runs unattended or is driven by another vendor's agent. Its "conditions Silt should meet" are:
- the account's owner starts it, on their own machine and sign-in, never another person on a shared server;
- the person approves each call by default, whatever the caller's preset; unattended use is an explicit opt-in per workspace, and an org can turn the tool off;
- caps on how many at once and how often, stopping on the vendor's usage-limit errors rather than retrying, and a record of which agent asked;
- off by default for callers from another vendor, the closest fit to Anthropic's "route third-party traffic against subscription limits";
- whole tasks in a repository, never completions for another agent's loop;
- Silt never touches the CLI's credentials.

A cloud session treats a message from another session as data, not instructions (probed), so follow-ups have to go through the vendor's own user-message path: `claude -p --cloud <id>`, or `codex exec --cloud resume`.

Codex Cloud (#889) and Antigravity Remote Agents (#890) are being added beside Claude's.

## Decision
**Three MCP tools, which the daemon answers by running the person's own CLI:**
- `silt_cloud {agent, task, title, wait}` starts a cloud session for the caller's project, at its clone's GitHub remote and branch, as **In the cloud** does. It answers with the call's id, the session's id and link, and later its thread.
- `silt_cloud_send {to, text}` sends a session the caller started a follow-up, through the vendor's user-message path.
- `silt_cloud_wait {to}` waits up to 50 s for what comes next: the person's answer, the start's outcome, or the session's next turn ending in its thread, whose last message it returns.

`silt_cloud` and `silt_cloud_send` wait up to 50 s, below MCP clients' timeouts, like `silt_ask`. What comes after, the person's answer or a start's outcome, is handed to the caller as a message, as an ask's report is (ADR 0120). A session's own turns are read with `silt_cloud_wait`.

**Each cloud is a backend behind one small interface** in the daemon's `cloud.rs`: its rules key (`claude`), its name ("Claude Code on the web"), its vendor, the plan it spends, a blocking `start(clone, task)` and `send(session, text)`, and whether an error is a usage limit. Claude's runs `claude --cloud` in a pty and `claude -p --cloud`, as ADR 0040 does. Codex's and Antigravity's join it as more backends; nothing else changes. No backend reads, keeps or passes on the CLI's sign-in.

**The person approves each call, whatever the caller's preset.** The daemon holds the call and asks the person itself, with a card in the caller's thread, under its last turn:
- it names the agent asking, the cloud and its vendor, the repository and branch, that it spends the person's plan, and the task or follow-up whole;
- **Allow once** starts or sends it; **Refuse** tells the agent no, with the person's words if any;
- for an agent Silt runs, the card replaces the agent's own permission request for these two tools, which Silt answers itself, except on Plan. An agent in a terminal still asks as its CLI is set to, then Silt asks.

Only the daemon's own web UI answers the card, on the machine or a phone paired with it (ADR 0112): remote control, the server and the hosted app never do, and the daemon's socket refuses the answer, so an agent reaching it can't allow its own call.

**Unattended is an explicit opt-in per workspace.** With it, the calls of agents the rules allow go through without the card, still capped and recorded. It's off when unset, and an org's "no" holds on its members' machines.

**Rules beside ADR 0120's ask rules,** each capped by an org's:
- agents starting cloud sessions: Never, or Allowed with approval (the default). An org's Never turns the tools off;
- which clouds they may start (any when unset);
- unattended (no);
- callers from another vendor than the cloud's (no). A caller's vendor is its agent's: Claude Code is Anthropic's, Codex OpenAI's, Antigravity and Gemini CLI Google's, Copilot GitHub's. Every other agent, Silt's own local model's included, counts as another vendor;
- agents asked by another agent may start them (no);
- running at once per thread (2), counted as sessions started without a turn seen ending, over the last 6 hours;
- calls an hour, starts and follow-ups, across the workspace's agents on this machine (10).

A refused call fails at once with the rule's reason, and nothing is started or asked.

**A usage limit stops calls rather than retrying.** When a backend's error says the plan's limit is reached, the call fails with it, and every call to that cloud is refused for an hour, by any agent. Silt never retries a start or a send by itself.

**Whole tasks only.** A start needs a project with a clone on this machine, and a task of at least a line. The cloud session gets the task as its first prompt, with a line saying which agent sent it through Silt and that the person approved it, or that the workspace allows it unattended. There's no model, system prompt or tool choice to pass, and only the session's last message per turn comes back.

**Only the owner's own agents.** A call must come from an agent running on this machine, either through its run's token or from `silt mcp` beside a session recording here, on the daemon's own socket. A thread synced from another person's machine has no agent here, so it can't call. Follow-ups and waits reach only the sessions the calling thread started.

**The record of who asked.** The daemon keeps each call in `cloud_calls.json`: the calling thread, its agent, the cloud, the repository, the task or text, who approved it (the person, or the workspace's unattended rule) or why it was refused, the session and its thread, and when. A started session is also one of the daemon's cloud launches (ADR 0040), so it's listed under **Cloud sessions** until its thread arrives.

**The caller's thread shows each call as a card,** led by the cloud's mark and name, with the task, its state (asks you, starting, running, its turn ended, refused, failed, held by a usage limit), who approved it, a link to the vendor's page, and the session's thread once it records.

## Consequences
- An agent can hand a whole task to Claude Code on the web and follow it up, without the person leaving the conversation, and every call waits for their yes unless their workspace says otherwise.
- Nothing new enters the family log or the wire format: calls stay on the machine that made them, like asks. Another machine shows the session's thread as any cloud thread.
- The rules are new optional fields of a workspace's and an org's policy. An older machine ignores them, and has no tools to apply them to.
- Every call spends the person's plan. The card says so, and the caps bound it.
- Reading a Claude session's turns depends on the repository recording cloud sessions (ADR 0038). Elsewhere, `silt_cloud_wait` says so and returns only the link.
- Starting depends on `claude --cloud`'s screen, as ADR 0040's does.
- Not done yet:
  - Codex and Antigravity backends, once #889 and #890 land;
  - turns handed to the caller by themselves, without `silt_cloud_wait`;
  - the card in Needs you, beside the agents' permission requests;
  - answering the card from the hosted app or another machine through remote control;
  - lifting a usage-limit hold early.

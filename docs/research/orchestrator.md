# An orchestrator for Silt

Researched 2026-12-12. The question: how could something in Silt create and manage threads and projects by itself, across a person's machines? This note surveys how other tools do it, lists what Silt already has and lacks, and sets out the designs to choose between. Nothing here is decided, and there is no ADR yet.

Claims marked *(unverified)* come from secondary sources.

## The short version

| Question | Answer |
|---|---|
| Is this new ground? | **Placement is.** Nearly every orchestrator runs its workers where the lead runs, or in the vendor's cloud. Only Cursor's self-hosted pools and Claude Projects place work on the person's own machines. Silt already has the daemons, the control channel and handoff for it. |
| How far is Silt today? | **About halfway.** `silt_ask` ([ADR 0120](../adr/0120-agents-ask-other-agents.md)) is an orchestrator for one machine and one project: a child thread, narrowed permissions, a report and a wake. Missing are a remote start of a new thread, a project reaching a machine that lacks it, what each machine offers, and any record of an ask that syncs. |
| What drives it? | **Three candidates:** a lead agent with tools (A), a plan Silt itself runs (B), or a queue with triggers (C). They share the same parts underneath, so the parts come first. |
| What do I recommend? | **The shared parts, then A, with Silt keeping a ledger of what the lead started.** It is the smallest step from asks, and the ledger is what B would run later without a lead. |
| What goes wrong elsewhere? | Runaway fan-out, lost context in handoffs, status the agents report wrongly, review as the bottleneck, and approvals that don't pass between agents. Each has a part below that answers it. |

## What other tools do

| System | What orchestrates | A unit of work | Where it runs | How results come back | Limits |
|---|---|---|---|---|---|
| Claude Code subagents [1] | The LLM, turn by turn | A subagent, optionally in a worktree | The lead's process | The result as a notification | Depth 3, 20 at once |
| Claude Code agent teams [2] | An LLM lead | Full sessions, no worktree isolation | The lead's machine | Mailbox files and a locked task list | No nesting; 3 to 5 advised, no hard cap |
| Claude Code workflows [3] | A script the LLM writes and a runtime runs | Subagents | The lead's machine | Script variables, journalled for replay | 16 at once, 1,000 calls |
| Claude Projects [4] | An LLM coordinator | A cloud session on its own branch | Cloud, or a folder on a named computer | Threads report back | Thread caps are instructions, "not a hard cap" |
| Codex [5] | An LLM parent, or the person in the app | Threads: local, worktree or cloud | Local or vendor cloud | Summaries to the parent | 6 threads, depth 1 *(unverified)* |
| Cursor cloud agents [6] | The person, an API or an automation | A VM on its own branch | Vendor cloud, or self-hosted pools matched by labels | A pull request | Spend and worker caps |
| Devin managing Devins [7] | An LLM coordinator | A full Devin in its own VM | Vendor cloud | The coordinator reads children's work and messages them | Usage monitoring |
| Factory Missions [8] | An LLM plans, a program runs the plan | A fresh worker per feature, one after another | The CLI | Shared files; validators per milestone | Workers can't spawn workers |
| Gas Town [9] | An LLM "Mayor" and patrol agents | A worktree per worker; state in a git-backed issue ledger | One machine | Mailboxes; a merge queue | Dispatch caps |
| Vibe Kanban, Conductor, Zed [10] | The person, on a board | A worktree per task | Local | The person reads diffs | The person's attention |

**Six shapes recur:**
- **An LLM lead with tools.** Flexible and needs no setup. The lead's context is the bottleneck, and its limits hold only where the harness enforces them.
- **A script or plan with LLM leaves.** Repeatable, resumable and capped. Rigid, and the plan still needs a person's approval since an LLM wrote it.
- **A board the person drives.** Safe and legible, and no faster than the person.
- **An issue tracker as the queue.** State survives crashes. The merge queue becomes the choke point.
- **Peers with shared claims.** Nothing central to fail. Duplicated work and leaked locks, unless tests are a strong judge.
- **Triggers.** A schedule or webhook starts a session. Nothing carries between runs.

**What they report going wrong:**
1. **Parallel writers conflict.** Agents make clashing decisions when they write the same code. Extra agents pay off most for research and review [7][2].
2. **Handoffs lose context.** A worker starts fresh. Leads assume workers know what they know, and workers don't report back unless made to [7][11].
3. **Results relayed through the lead degrade.** They should travel as references to the work itself [11].
4. **Fan-out runs away.** Multi-agent runs cost about 15 times a chat's tokens, and early leads spawned 50 workers for simple questions [11]. Only limits the harness enforces hold [4].
5. **Review becomes the bottleneck** [12]. A clean-context reviewer before the person is what helps [7][8].
6. **Self-reported status is wrong.** Workers forget to mark tasks done, and leads declare the work finished early [2].
7. **Approval doesn't pass between agents.** Telling a coordinator to go ahead leaves its worker waiting [4].
8. **State must outlive the orchestrator.** Leads compact, crash and drift [3][9].
9. **People lose track** of work spread over worktrees and machines [12].

## What Silt has

- **Asks** ([ADR 0120](../adr/0120-agents-ask-other-agents.md)). `silt_ask` starts another agent in a fork of the caller's thread, in the caller's tree or its own checkout. The report is the asked agent's last message, and an idle caller is woken with it. `AskPolicy` caps who may be asked, the preset, asks at once (2) and depth (1).
- **Agents that know of each other** ([ADR 0090](../adr/0090-agents-aware-of-each-other.md)): `silt_agents` and `silt_message`, on one machine.
- **Remote control** ([ADR 0026](../adr/0026-hosted-mode-and-remote-control.md)). The server relays the person's commands to their daemons, each checked again on the daemon. Daemons report their agents' states every 30 seconds, and the server turns changes into inbox notes.
- **Handoff** ([ADR 0009](../adr/0009-sync-and-handoff.md)): leases, the server's git mirror and bundles, so a thread's code and session reach another machine.
- **Machines without a server** ([ADR 0108](../adr/0108-machines-over-ssh.md), [ADR 0136](../adr/0136-every-connected-machines-threads-in-one-list.md)). The desktop app tunnels to daemons over SSH and lists every machine's threads.
- **Rules and scoped tokens** ([ADR 0065](../adr/0065-workspaces.md), [ADR 0172](../adr/0172-a-server-is-one-org.md)). A workspace's and an org's rules are enforced wherever Silt starts an agent, and a run's token only reaches its own thread and workspace.
- **Chats** ([ADR 0059](../adr/0059-chats-without-a-project.md)): threads that belong to no repository, private and following the person. A lead that spans projects could be one.
- **Merge requests with approval** ([ADR 0010](../adr/0010-forks-pulls-and-merge-requests.md)), **Silt's sandbox** ([ADR 0093](../adr/0093-silt-sandboxes-the-agents-it-starts.md)), and **each agent's plan usage** ([ADR 0095](../adr/0095-an-agent-s-plan-usage-in-the-composer.md)).

## What's missing

1. **No command starts a new thread on another machine.** `RemoteCommand::Start` continues a thread that exists (`silt-daemon/src/control.rs`, `clone: None`). [#128](https://github.com/Urcra/silt/issues/128) wants this for the composer too.
2. **Nothing clones on demand.** A start fails with "this machine knows no clone of X". `POST /api/projects/clone` takes a URL and a path from the person, and isn't reachable through the control channel. The server knows each project's origin and holds a mirror, and uses neither for this.
3. **An agent can't reach other machines.** Its MCP requests are `Scoped` to its thread and answered locally. Asks use the local registry, fork and checkout ([#55](https://github.com/Urcra/silt/issues/55)), and messages stay on the machine ([#77](https://github.com/Urcra/silt/issues/77)).
4. **An ask isn't synced.** It lives in `asks.json`, so another machine sees a plain fork ([#22](https://github.com/Urcra/silt/issues/22)), and a daemon restart reads a running ask as stopped.
5. **The server knows little about a machine:** its name, whether it's online, and the agents it could start. It doesn't know the clones it holds, its load, its plan usage, its OS or its local models.
6. **Every relayed command is the person's.** The daemon checks that the sender is its own person, and capabilities are per device. Nothing stands for "an agent, on the person's behalf, from thread X".
7. **Only prompts wait for an offline machine** (7 days). A start is refused.
8. **Nothing wakes on a schedule or an outside event.** There are no timers, triggers or webhooks, and a message for an idle agent waits for its next prompt ([#163](https://github.com/Urcra/silt/issues/163)).
9. **The rules have nothing for this:** no cap on threads started, and no say per machine.

## The parts every design needs

**1. Start a thread on a machine.** Two paths, since a family needs a base commit that the starting machine may not have:
- **Fork and send**, for the lead's own project. The lead's daemon forks its thread, syncs it, and the other machine resumes the fork. The worker gets the lead's uncommitted edits, as an `own` ask does.
- **Start there**, for another project. A new command names the project by its origin, a base, the agent and its settings, and the prompt. The target daemon makes the thread and answers with its id.

**2. A project reaches the machine.** Each machine gets a folder where Silt may clone (a setting, off until set). A start for a project the machine lacks clones it there: from origin, else from the server's mirror. A new project is `git init` on one machine ([ADR 0053](../adr/0053-projects-without-a-remote.md)) and reaches the others through the mirror. Making a repository on a forge would be an action of the GitHub plugin, approved as its other writes are.

**3. What each machine offers.** Each daemon reports, beside its agents: the projects it holds a clone of, how many agents it runs, each agent's plan usage, its OS, its local models, and labels the person gives it (`gpu`, `always-on`). Placement is a pure function over these. It filters by online, allowed, agent signed in and labels, then prefers a machine with the clone, fewer running agents and more of the plan left. A refusal says why.

**4. A record that syncs.** Who started which thread, for what, and how it stands. Without it the tree can't be shown on another machine, can't survive the lead's compaction, and can't move with the lead on handoff. Where it lives is open (below). Each task's state comes from its thread's state as the daemon reports it, never from what an agent says of itself.

**5. Reports across machines, and waking.** The worker's last message goes back as a `Report`, through the server, to the lead's machine, which wakes an idle lead as `hand_over_reports` does today. The worker's thread syncs as any thread does, so the lead reads more with `silt_fork_read` or `silt_history_read` rather than having it retold.

**6. Whose command it is.** A start from an agent carries the person, the device and the thread it came from. The target daemon checks, as for any peer content ([ADR 0016](../adr/0016-untrusted-peer-content.md)):
- a new capability on the target machine, off by default: agents on my other machines may start threads here;
- the target workspace's rules, and that it's the same workspace: a lead never starts work in another;
- that the preset is no higher than the lead's.

A worker's permission requests go to the person's inbox. The lead never answers them.

**7. Limits the daemon enforces.** New rules beside `AskPolicy`: orchestration allowed or not, which machines, threads at once per machine and per lead, threads in total per lead, depth (1), whether it may clone or make projects, and a plan-usage mark above which nothing new starts.

**8. One stop.** Stopping the lead's run stops every thread it started, on every machine. Stopping the lead's turn doesn't, as the workers are meant to outlive it. This differs from asks, where stopping the turn stops them.

## Designs

### A. A lead agent with tools
The orchestrator is an ordinary thread whose agent has more tools: list machines and projects, start a thread (project, machine or `any`, agent, model, prompt), wait for one, message it, stop it, and make or clone a project. Its workers are ordinary threads nested under it. A lead for one project is a thread in it; a lead across projects is a chat.
- **For:** the smallest step from asks, and it finishes #55, #77, #128 and #163 on the way. Any harness can lead, which no vendor's orchestrator offers. The lead is a thread, so it hands off, forks and is searchable like any other.
- **Against:** the lead's context and judgement are the bottleneck, and leads drift. The limits must be the daemon's, never the prompt's. A lead exists only while some machine holds its lease and can be woken.

### B. A plan Silt runs
The orchestration is a record: tasks with dependencies, each with a prompt, a project, an agent and where it may run. A Sans-I/O state machine in a pure crate takes events (a thread ended, a machine came online) and gives commands (start this there). An agent or the person drafts the plan, the person approves it, and Silt runs it with no LLM in the loop. Whichever daemon holds the plan's lease runs it.
- **For:** hard limits and resumption come naturally. It costs no lead tokens, doesn't drift, and shows as a board.
- **Against:** rigid. Replanning mid-run needs an agent again. It needs a new record, its sync and its UI before anything works.

### C. A queue with triggers
Work arrives from outside: issues with a label, the drafts queue, a schedule. Each item becomes a thread on whichever machine has room.
- **For:** the simplest to explain, with no coordinator to go wrong. An offline machine takes nothing.
- **Against:** nothing decomposes a task or sees across tasks. Results arrive as one merge request each, which is the review bottleneck. Silt has no inbound triggers yet.

### D. Only the parts, for outside orchestrators
Silt offers the parts as CLI commands and MCP tools, and leaves the orchestrating to whatever the person runs: Claude Code's workflows, a script, CI.
- **For:** little to build beyond the parts, and independent of any harness.
- **Against:** no view of the whole in Silt. It complements the others rather than replacing them.

### Recommended: the parts, then A, keeping a ledger
Build parts 1 to 8, then A. Each start writes a row in the synced record, so Silt holds the tree and enforces the limits against it. That record is B's plan in a simpler form: B later adds dependencies and a runner over it, and C adds triggers that append rows. D comes free, as the same requests from the CLI.

**How results come back,** given what goes wrong elsewhere:
- Workers in the lead's project fork from the lead, each in its own checkout. The lead takes their changes as a pull within the family, and the person reviews one merge request, the lead's.
- Workers in other projects each end in a merge request to their own project.
- The lead can open a merge request and never approves one.
- Before the person sees it, a review ask on another model reads the change with a clean context.

## Open questions

1. **Where the record lives.**
   - **In the family log:** the worker's family names who started it, and the lead's family holds its tasks. It moves, forks and syncs with the threads, and fixes #22. It changes the wire format.
   - **A table on the server:** simple, but then there is no orchestration without a server.
   - **A reserved project of its own,** as memory has ([ADR 0137](../adr/0137-agents-memory-follows-the-person.md)): history and merging for free, but harder to enforce limits against.
2. **Machines with no server.** The control channel needs one. Over SSH alone, only the desktop app knows the machines, and a worker's thread wouldn't sync to the lead's machine, so the lead would get its report and nothing more.
3. **How much it may do unasked.** Whether starting on another machine, cloning and making a project each ask the person the first time, and whether threads an agent starts must run in Silt's sandbox.
4. **Whose machines.** One person's only, which fits remote control as it is, or an org's shared runners too.
5. **Which use comes first.** One large task split up and brought back as one review, a backlog of independent tasks across projects, or a long-lived lead that watches everything. The first wants A, the second C.
6. **Cloud sessions as a place to run** ([ADR 0040](../adr/0040-cloud-sessions-from-the-web-ui.md)), beside the person's machines.

## Sources
Fetched 2026-12-12 unless dated.

1. Claude Code subagents: https://code.claude.com/docs/en/sub-agents.md
2. Claude Code agent teams: https://code.claude.com/docs/en/agent-teams.md
3. Claude Code workflows: https://code.claude.com/docs/en/workflows.md
4. Claude Projects: https://code.claude.com/docs/en/claude-projects.md ; scheduled tasks: https://code.claude.com/docs/en/routines.md
5. Codex subagents: https://learn.chatgpt.com/docs/agent-configuration/subagents.md
6. Cursor cloud agents and self-hosted pools: https://cursor.com/docs/cloud-agent/self-hosted-pool.md ; "Scaling long-running autonomous coding" (2026-01-14): https://cursor.com/blog/scaling-agents
7. Cognition, "Devin can now manage Devins" (2026-03-19): https://cognition.com/blog/devin-can-now-manage-devins ; "Multi-Agents: What's Actually Working" (2026-04-22): https://cognition.com/blog/multi-agents-working
8. Factory Missions (2026-04-10): https://factory.com/news/missions-architecture
9. Gas Town: https://github.com/steveyegge/gastown
10. Zed parallel agents (2026-04-22): https://zed.dev/blog/parallel-agents ; Vibe Kanban's shutdown (2026-04-10): https://vibekanban.com/blog/shutdown
11. Anthropic, "How we built our multi-agent research system" (2025-06-13): https://www.anthropic.com/engineering/multi-agent-research-system
12. Simon Willison on parallel coding agents (2025-10-05): https://simonwillison.net/2025/Oct/5/parallel-coding-agents/

Protocols: ACP's `session/fork` is still optional and unstable, and its proxy-chains proposal defers many-to-many topologies (https://agentclientprotocol.com/rfds/proxy-chains.md). MCP's Tasks extension gives a long-running call a durable id and states, `input_required` among them (https://modelcontextprotocol.io/extensions/tasks/overview.md), which would suit a wait on a worker better than `silt_ask`'s 50 seconds.

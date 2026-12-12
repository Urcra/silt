# An orchestrator for Silt

Researched 2026-12-12. The question: how could something in Silt create and manage threads and projects by itself, across a person's machines? This note surveys how other tools do it, lists what Silt already has and lacks, and sets out the designs to choose between. Its second half looks at the orchestrator as a resident assistant, one the person asks from anywhere without starting a thread. Nothing here is decided, and there is no ADR yet.

Claims marked *(unverified)* come from secondary sources.

## The short version

| Question | Answer |
|---|---|
| Is this new ground? | **Placement is.** Nearly every orchestrator runs its workers where the lead runs, or in the vendor's cloud. Only Cursor's self-hosted pools and Claude Projects place work on the person's own machines. Silt already has the daemons, the control channel and handoff for it. |
| How far is Silt today? | **About halfway.** `silt_ask` ([ADR 0120](../adr/0120-agents-ask-other-agents.md)) is an orchestrator for one machine and one project: a child thread, narrowed permissions, a report and a wake. Missing are a remote start of a new thread, a project reaching a machine that lacks it, what each machine offers, and any record of an ask that syncs. |
| What drives it? | **Three candidates:** a lead agent with tools (A), a plan Silt itself runs (B), or a queue with triggers (C). They share the same parts underneath, so the parts come first. |
| What do I recommend? | **The shared parts, then A, with Silt keeping a ledger of what the lead started.** It is the smallest step from asks, and the ledger is what B would run later without a lead. |
| Can it be something you just ask, as Dots, Hermes and OpenClaw are? | **Yes, as a front conversation over the same parts.** A question is answered by one of the person's agents in a session of Silt's own, as the Auto judge runs, with tools over the person's threads. Work becomes ordinary threads. See [A resident assistant](#a-resident-assistant). |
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

## A resident assistant

The designs above start from a thread: someone opens a lead and gives it a task. The other shape is an assistant that is always there. The person asks it something from wherever they are, with no thread or chat started first, and it answers or starts work and comes back later.

### What the references are
- **Dots is OpenAI's,** not Google's [13]. It is an always-on agent in ChatGPT with a cloud computer of its own, one main conversation and a thread per task. Google's nearest are Gemini's Tasks, first called Spark, and the Gemini minis launched 2026-12-09 [14].
- **Hermes** is Nous Research's Hermes Agent [15]: open source, one gateway process on the person's machine, reached through some 25 messaging adapters, with memory and skills it writes itself.
- **Clawdbot** is now OpenClaw [16], renamed twice in January 2026. It is also open source and also one gateway daemon per host, reached through WhatsApp, Telegram, Slack, Signal and others.
- **The closest to Silt's case is Claude Code's Projects** [4]: one long-running coordinator conversation, with each piece of work a thread. "A quick question usually gets an answer in the conversation."

### How they are built

| | Where it runs | The conversation | How you reach it | Answer or act | Coming back |
|---|---|---|---|---|---|
| OpenClaw [16] | A gateway daemon on the person's machine | One main session for every direct message, compacted and never reset | Messaging apps | Answers itself; spawns sub-agents, or coding agents over ACP | A periodic check, now off by default, and cron |
| Hermes [15] | A gateway process, with a watchdog | A session per chat | Messaging apps, email, SMS, CLI | Answers itself; a background command starts a fresh session and posts its result back | Cron, with a script that can skip the model |
| Dots [13] | A cloud computer per dot | One main conversation, a thread per task | A tab in ChatGPT, Slack, messages, its own email address | Starts work or Codex tasks | Activity and Scheduled views |
| Gemini Tasks [14] | Google's cloud | Tasks apart from chats | The Gemini apps | A Chat or Task switch the person sets | Schedules |
| Claude Projects [4] | Anthropic's cloud; a thread on the person's computer pauses while it sleeps | One coordinator conversation and threads | Web, desktop, phone | A quick question is answered in place; work becomes a thread | An overview pane and notifications |

**What they agree on:**
1. **A front conversation and worker sessions.** The front sees what workers report, not their every step.
2. **A quick question makes no work object,** and a wrong guess is cheap to correct: "answer that here instead" [4].
3. **An endless conversation runs from summaries.** OpenClaw and Hermes both dropped timed resets for compaction. Claude's coordinator reads recent messages, recent threads and memory, never the whole history [4].
4. **What is put in every turn is small.** Hermes caps its memory near 1,300 tokens and freezes it for a session, so the prompt cache holds [15].

**What went wrong:**
1. **Whatever comes in is an attack.** Hidden instructions in contact cards and location pins ran scripts in OpenClaw, and a pretext email got credentials forwarded [17]. An assistant that reads private data, takes in outside content and can act has all three parts of the lethal trifecta [18].
2. **The local gateway is a target.** One OpenClaw flaw stole the gateway's token with one click and ran code *(CVE-2026-25253, unverified)*.
3. **Skill marketplaces get poisoned.** A first audit of OpenClaw's found 341 of 2,857 skills malicious *(unverified)*.
4. **One shared session leaks** between the people who can message it [16].
5. **Checking in on a timer is where the money goes,** as each check sends the grown context again. OpenClaw turned its check off by default, and Hermes lets a script decide whether to wake the model at all [15][16]. A Claude project costs nothing until something wakes it [4].
6. **An approval with nobody there must fail closed,** and be answerable where the person is. Telling the coordinator to go ahead doesn't unblock a thread [4].
7. **Vendors closed consumer sign-ins to other harnesses.** Anthropic and Google both cut off OpenClaw's use of subscriptions in 2026 [19]. Silt drives the person's own CLI, which both still allow, but [ADR 0156](../adr/0156-no-automated-antigravity-on-personal-sign-ins.md) shows where unattended runs sit with a vendor's terms.

### What Silt has for it
- **Two model calls outside any thread.**
  - A page's `sample` ([ADR 0072](../adr/0072-what-an-artifacts-page-can-do.md)) runs Claude Code in print mode with no tools and records nothing. It already streams from one of the person's online machines to the hosted app, through the control channel.
  - The Auto judge ([ADR 0132](../adr/0132-auto-for-agents-without-an-auto-mode.md)) starts any ACP agent in a session of its own, on the person's sign-in, sandboxed, allowed only to read. It isn't a thread, and nothing of it enters the log but its verdict.
- **The answers to "what's going on?" are views already:** threads and their states, what runs on other machines, the inbox, merge requests, each agent's plan usage, and search across history, compaction included.
- **Memory that follows the person** ([ADR 0137](../adr/0137-agents-memory-follows-the-person.md)), across agents and machines.
- **Reserved projects** (`silt:chats`, `silt:memory`), for threads that are the person's own, private, and outside the thread lists.
- **A primer for a new session** (`primer()`, up to 24,000 characters of what came before), made for handing a thread to another agent.
- **The palette** (`mod+k`), on every screen and on the phone, the inbox with Web Push, and dictation.
- **One limit:** the server runs no agent ([ADR 0026](../adr/0026-hosted-mode-and-remote-control.md)), so one of the person's machines must be online for the assistant to answer.

### What's missing for it
1. **No question that has tools and no thread.** `sample` is Claude only and has no tools. The judge's loop is the pattern, but it's the judge's own code.
2. **No token for the person.** A run's token is tied to a thread, and scoped requests may only read history. Listing threads, the inbox or machines, and starting a thread, can't be offered as tools.
3. **Nowhere for the conversation to live.**
4. **No relayed question.** The server's only path to a model on a machine needs an artifact that declares `sample`.
5. **No way to hear back.** Notifications open the app and take no reply, and no inbox kind says the assistant answered.
6. **No way in from outside.** Plugins run only when an agent calls them: no event, timer or listener. The desktop app has no tray, global shortcut or quick window, and the CLI has no one-shot question.

### How it could work

**A question is answered by one of the person's own agents, in a session of Silt's own.** The judge's loop becomes a shared part, which `sample` and the judge can use too.
- The agent and model are a setting, as the judge's are: any agent the workspace allows, or `local`.
- The session has Silt's assistant tools and nothing else. The daemon refuses its edits and commands, as it refuses the judge's. Anything that touches files or the network is work, and work is a thread.
- The session stays up while the person is talking and is dropped when idle. The next question starts a fresh one, primed with memory and the last exchanges. So no context grows without bound, and the next answer can come from another agent or machine.

**The conversation is Silt's, not the agent's.** It is one stream per person: questions, answers, and what was started. It is kept as a thread of a new reserved project, as memory is, so that sync, search and redaction come with it. It is private, never leased, and left out of the thread lists. A server table would be simpler, but wouldn't exist without a server.

**Tools at the person's level,** behind a new kind of token with no thread:
- **Read:** threads and their states on every machine, the inbox, merge requests, machines, plan usage, history search and reading, memory.
- **Act:** start a thread, through parts 1 to 3 above, and prompt, queue or stop one.
- **Never:** answer a permission request or approve a merge request. The assistant shows those as cards with the inbox's own buttons, and the person's tap is the answer.

**Answer or act is the assistant's call, and cheap to undo.** An answer has "Start a thread instead". Started work shows as a card with Stop. A question that grows becomes a chat, carrying the exchange as its primer.

**Which machine answers.** The one whose page is open. From the hosted app or a phone, a machine the person names as home, else any online one with the capability. With none online, the question waits or is refused, as a prompt for an offline machine is.

**Ways in, in order:**
1. The palette, on every screen: a `?` prefix or an Ask group, with the answer streamed in place.
2. A pinned place in the sidebar and a tab on the phone: the stream, beside what's running and what needs the person. Much of "what's going on?" needs no question.
3. Push when an answer or a report arrives.
4. The desktop app's global shortcut and quick window, and a one-shot CLI question.
5. Messaging apps, as plugins, last. Each needs an inbound export in the plugin model, pairing that refuses by default, and a listener: the server for webhooks, or one named machine for polling.

**Coming back needs no timer.** The server already writes `finished`, `errored` and `permission` notes from machines' reports, with no model. A started thread's report wakes the assistant once, as an ask's report wakes its caller. Schedules come later, with a check that costs no model call.

**Guards, from what went wrong elsewhere:**
- The assistant's own session reaches nothing outside Silt. What it reads of threads may still hold hostile text, from the web or another person's fork ([ADR 0016](../adr/0016-untrusted-peer-content.md)).
- So a start asks the person unless the session has read only Silt's own lists since their last message, or the rules say otherwise. Started threads run in Silt's sandbox, at no more than the workspace's cap.
- A question arriving from outside the app always asks before it starts anything.
- Nothing is installed from a marketplace on the assistant's say.

### How this changes the recommendation
The assistant is design A's lead made permanent and given a front door. It needs the same parts 1 to 8, plus the session, the person's token, the stream and the ways in. A lead thread stays useful for one large task split up inside a project, and the assistant can start one.

It can come in two steps:
1. **Ask.** The session, the read tools, the stream and the palette, on one machine. This is useful before any of the cross-machine parts exist.
2. **Act.** Starting threads, here first and then on other machines as parts 1 to 3 land.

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

For the assistant:

7. **One assistant, or one per workspace.** An agent's history tools answer for its workspace only ([ADR 0065](../adr/0065-workspaces.md)), and an org may allow different agents in each. One per workspace keeps that rule. One for the person is what Dots and OpenClaw are, and breaks it.
8. **Whether messaging apps are needed at all.** They are what Hermes and OpenClaw are known for, and where their incidents came from. The phone app with push reaches the person anywhere without a third party.
9. **How much is kept.** Every exchange in the stream, or only those that started something.
10. **What it may start without asking.**
11. **Whether it speaks first:** a morning summary or a nudge about a stuck thread, or only answers and reports.
12. **With no machine online,** whether a question waits, is refused, or the server may hold a model key of its own, which it has never done.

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

13. OpenAI, "Getting started with your dot": https://help.openai.com/en/articles/20001530-getting-started-with-your-dot ; TechCrunch on its rollout (2026-12-02): https://techcrunch.com/2026/12/02/openai-rolls-out-dots-agent-to-chatgpt-plus/
14. Gemini's tasks: https://support.google.com/gemini/answer/17094507?hl=en ; TechCrunch on Gemini minis (2026-12-09): https://techcrunch.com/2026/12/09/google-launches-gemini-minis-cute-assistants-like-dots-and-muse-meant-to-help-you-with-work/
15. Hermes Agent: https://github.com/NousResearch/hermes-agent ; its docs on messaging, memory and cron: https://hermesagent.com/docs/user-guide/messaging
16. OpenClaw's docs on sessions, the periodic check, ACP agents and security: https://docs.openclaw.ai/concepts/session , https://docs.openclaw.ai/gateway/heartbeat , https://docs.openclaw.ai/tools/acp-agents , https://docs.openclaw.ai/gateway/security
17. The Hacker News on attacks through OpenClaw's inbound content (2026-06): https://thehackernews.com/2026/06/new-attacks-trick-openclaw-ai-agent.html
18. Simon Willison on the lethal trifecta (2025-06-16): https://simonwillison.net/2025/Jun/16/the-lethal-trifecta/ ; on "claws" (2026-02-21): https://simonwillison.net/2026/Feb/21/claws/
19. The Register on Anthropic's subscriptions and other harnesses (2026-04-06): https://www.theregister.com/2026/04/06/anthropic_closes_door_on_subscription/ ; Anthropic's current page: https://support.claude.com/en/articles/15036540-use-the-claude-agent-sdk-with-your-claude-plan ; VentureBeat on Google and Antigravity (2026-02): https://venturebeat.com/orchestration/google-clamps-down-on-antigravity-malicious-usage-cutting-off-openclaw-users

Protocols: ACP's `session/fork` is still optional and unstable, and its proxy-chains proposal defers many-to-many topologies (https://agentclientprotocol.com/rfds/proxy-chains.md). MCP's Tasks extension gives a long-running call a durable id and states, `input_required` among them (https://modelcontextprotocol.io/extensions/tasks/overview.md), which would suit a wait on a worker better than `silt_ask`'s 50 seconds.

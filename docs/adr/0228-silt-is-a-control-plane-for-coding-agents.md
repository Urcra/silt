# 0228: Silt is a control plane for coding agents

- Status: accepted
- Date: 2026-12-17
- Amends: [ADR 0006](0006-product-direction.md) (what Silt is, which surface comes first, and where agents started by Silt stand), [ADR 0007](0007-agent-session-capture.md) (the agent CLI in a terminal is one way in, not the main one)
- Builds on: [ADR 0017](0017-acp-agents-only.md), [ADR 0041](0041-the-desktop-app.md), [ADR 0044](0044-the-standard-agent-workspace.md), [ADR 0065](0065-workspaces.md), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md), [ADR 0134](0134-no-telemetry-and-an-offline-switch.md)

## Context
ADR 0006 set Silt's direction as async handoff, forking, merge requests and history, under the agent CLI a person already runs. People would keep using `claude` or `codex` in a terminal, with Silt recording underneath, and the web UI was for browsing, review and launching resumes. Agents driven by Silt over ACP, and a harness of Silt's own, were "later additions".

What was built since went further than that:
- **The desktop app is where most work starts** (ADR 0041, ADR 0064). It opens on a composer (ADR 0044), runs any ACP agent, and shows every machine's threads in one list (ADR 0136), including machines over SSH (ADR 0108) and WSL distributions (ADR 0160).
- **Every agent gets the same controls.** One set of permission presets (ADR 0114), Auto for agents without an auto mode (ADR 0132), steering mid-turn (ADR 0111, ADR 0138), the same review, and switching agent within a thread.
- **Silt adds abilities to every agent:** history across compaction, the repository's skills and rules, agents aware of each other (ADR 0090) and asking each other (ADR 0120), artifacts (ADR 0068), deep research (ADR 0164), computer use mirrored to each model's own format (ADR 0161), local models and an agent of Silt's own (ADR 0092), and usage and cost across agents (ADR 0223).
- **Agents run under rules the person or their org sets:** workspaces with an allowed list of agents and a cap on what they may do (ADR 0065, ADR 0172), Silt's own sandbox, where agents never hold credentials (ADR 0093, ADR 0106), plugins and MCP servers for what they reach beyond it (ADR 0104, ADR 0224).
- **Data stays with whoever runs Silt:** no telemetry and no Silt service (ADR 0134), self-hosted servers, Local only workspaces, redaction (ADR 0019) and purging threads everywhere (ADR 0013).

The README, the landing page, the guide and the roadmap still lead with ADR 0006's picture, so they describe a smaller product than the one that exists, and some lines are no longer true, such as "Silt doesn't run a model of its own".

## Decision
**Silt is a control plane for coding agents.** It runs the agents a person already uses, and their own models, behind one interface, adds to what each can do, and keeps them under rules and on machines the person or their org controls.

**The pillars, in the order Silt presents them:**
1. **Any agent, one place.** Claude Code, Codex, Gemini CLI, Antigravity CLI, OpenCode, GitHub Copilot CLI, any ACP agent, or a model on the machine, with the same composer, permissions, review and history, and a thread can move from one agent to another.
2. **More from every agent.** What Silt adds is offered to each agent as far as it can take it, rather than to one vendor's.
3. **Sandboxed, under your rules.** Workspaces and orgs decide which agents run, how freely, and what they reach; the sandbox keeps credentials and production out of the agent's reach.
4. **Your data stays yours.** No telemetry, no Silt service, servers you host, an offline switch, local models.
5. **Pick up anywhere.** ADR 0006's handoff, forks with their conversation, merge requests and full history, now one pillar among the others, and still the foundation the rest is built on.

**The desktop app comes first.** Docs start from it: install, open, pick a folder, an agent and a preset, and prompt. The web UI on `silt open` and the hosted app are the same interface. Running an agent CLI through Silt in a terminal (`silt claude` and the others) keeps working as it does, and the docs present it as another way in, for people who prefer the terminal.

**Agents started by Silt are first-class.** ADR 0006's "later additions" are reversed: an agent the desktop app runs over ACP gets everything a recorded terminal session does, and more, such as artifacts, questions and Auto.

**Live multiplayer still comes last,** as ADR 0006 decided.

**What stays from ADR 0006:** a thread has one writer at a time, forks are snapshots with optional pulls, merge requests need approval, nothing is lost at compaction, and conversation travels with code. What stays from ADR 0007: each agent's own session is kept verbatim and restored natively.

## Consequences
- The README, `docs/landing.md`, the guide's index and the site's order of pages lead with the pillars above, and the desktop app. CLAUDE.md's focus line points here, and ROADMAP.md's direction follows it.
- The guide gains pages for the desktop app, installing and updating, usage and cost, and data protection, and the agents page leads with which agents run and what Silt gives each, rather than with recording a terminal session.
- Docs describe what Silt does without naming other products as comparisons.
- User-facing docs (the README, the roadmap, the landing page, the guide, self-hosting, SECURITY.md and the CLI's help) say what Silt does without citing or linking ADRs, which stay for people working on Silt: the architecture and contributing docs, other ADRs and the code.
- Data protection is stated as what Silt lets its operator do, not as compliance: whoever runs Silt decides where data goes and answers for it.
- New work is weighed against the pillars: a feature for one agent should come with a plan for the others, or say why it can't.

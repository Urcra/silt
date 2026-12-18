# 0230: Agent accounts

- Status: accepted
- Date: 2026-12-17
- Amends: [ADR 0065](0065-workspaces.md) (a workspace's agent homes become accounts, and its rules and defaults name accounts), [ADR 0056](0056-signing-an-agent-in-from-the-web-ui.md) (a sign-in is an account's), [ADR 0095](0095-an-agent-s-plan-usage-in-the-composer.md) (plan usage is an account's), [ADR 0120](0120-agents-ask-other-agents.md) (an ask names an account), [ADR 0132](0132-auto-for-agents-without-an-auto-mode.md) (a judge is an account), [ADR 0157](0157-re-enable-antigravity-asks-usage-and-auto-judge.md) (the guide's warning separates an employer's account from rotating consumer ones)
- Builds on: [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md), [ADR 0114](0114-one-set-of-permissions-and-agents-by-their-marks.md), [ADR 0137](0137-agents-memory-follows-the-person.md)

## Context
People often have two sign-ins for one agent: their own, and one their employer pays for, such as a personal and a company Antigravity. The employer's data processing agreement covers work done with its account. The person's own account shouldn't be used for work, and the company's shouldn't be used for personal projects.

ADR 0065 gave each workspace an `env` for its agents, and the guide suggests setting `CLAUDE_CONFIG_DIR`, `CODEX_HOME` or `COPILOT_HOME` there so work keeps its own sign-in. That works for those agents, but:
- **It's invisible.** A thread records only `claude`, so nothing shows which account ran it, and nothing checks it on resume.
- **It's a default, not a rule.** A workspace without the variable runs the agent on the sign-in in the person's home folder, whichever one that is.
- **One workspace, one account per agent.** A personal project can't offer both.
- **The rest of Silt doesn't know.** Signing in from the web UI, plan usage, `silt_ask` and Auto's judge each go by the agent alone.
- **Antigravity can't be split at all.** It has no home variable. Silt builds its `--gemini_dir` overlay from `$HOME/.gemini`, and finds, restores and resumes its conversations there too, so only replacing `HOME` for the whole workspace would separate it.

## Decision
**An account is an agent, a name, a label, a colour and a home.** For example `agy:acme`, labelled "Acme", with its home in `$SILT_HOME/accounts/agy/acme/`.
- Accounts belong to this machine, like `agents.json`, and are kept in `accounts.json` in Silt's data. A home is a machine's, and a sign-in never leaves the machine it was made on.
- The name is a short lowercase slug, checked as an id, since it becomes part of a folder name and an argument. The label is free text, shown in the UI.
- The colour tints the agent's icon wherever the account shows: one of a few muted hues, each with a lighter shade for the dark theme. A new account takes the colour of the person's other accounts with the same name, so all of `acme` match. A `default` account keeps the plain icon.
- A home is either one Silt makes and manages (the default), or a folder the person names, such as an existing `~/.config/work/claude`.
- An account may instead sign in with a model API key, kept in the OS keyring under the account's name or printed by a command the person gives, such as `op read op://work/gemini/key`. A run gets it in the agent's own variable (`ANTHROPIC_API_KEY`, `GEMINI_API_KEY` and the rest), which Silt's sandbox already hands its gateway. Its home, where the agent takes one, still holds the agent's settings and transcripts.
- **Every agent has a `default` account**: the agent's own folder in the person's home, as today (`~/.claude`, `~/.gemini`), or wherever the process's variables point it. Someone with one account per agent never sees accounts, and nothing about them changes.

**Each adapter says how an account's home reaches its agent.**

| Agent | An account's home becomes | Its sign-in there |
|---|---|---|
| Claude Code | `CLAUDE_CONFIG_DIR` | `.credentials.json`, or on macOS a Keychain entry keyed to the folder |
| Codex, Qudiks | `CODEX_HOME`, `QUDIKS_HOME` | `auth.json` |
| GitHub Copilot | `COPILOT_HOME` | the keyring, under the login `config.json` names, so two logins stay apart; a home naming none runs on the person's own, so an account starts only once signed in |
| Gemini CLI | `GEMINI_CLI_HOME` (the folder holding `.gemini`) | `.gemini/oauth_creds.json` |
| Antigravity | the `.gemini` its `--gemini_dir` overlay links to, in place of `$HOME/.gemini` | a file in it, `antigravity-cli/antigravity-oauth-token`, as it's told with `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` |
| OpenCode | none: its accounts sign in with a key | `~/.local/share/opencode/auth.json`, which moves only with every tool's data folder |

- Each adapter's discovery, restore, import, memory, MCP configuration and settings paths read every account's home, not just the process's. Claude Code's, Codex's, Copilot's and Qudiks' already read every workspace's. Gemini CLI's and Antigravity's read only the process's home today, and so do the hook-less paths of OpenCode.
- **An adapter says whether an account's home keeps its sign-in apart.** Where it can't, as for OpenCode, a second account signs in with a key. Antigravity keeps its sign-in in the OS keyring where there is one, under a single entry for every `--gemini_dir` (`gemini:antigravity` in Windows' Credential Manager), so an account's home alone didn't keep it apart. agy's own `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` makes it keep the sign-in in a file in the `.gemini` it's given instead, so Silt sets it for every Antigravity account but `default`: in its runs, its sign-ins and its plan usage. Silt never reads or moves the token itself, which Google's terms forbid. A `default` account stays as it was, keyring and all.
- **An account that would borrow another's sign-in doesn't start until it's signed in.** Copilot, in a home naming no login, runs on the first Copilot sign-in in the keyring, the person's own: on Windows an empty `COPILOT_HOME` answered a prompt as them. So a Copilot account counts as signed in once its `config.json` names its login, and starting one that doesn't is refused, saying to sign it in. Claude Code, Codex and Gemini CLI keep their sign-in in a file in their home on Windows too, and an empty home of theirs asks for one.

**Workspace rules and defaults name accounts.**
- **An account is allowed in every workspace until a workspace's rules say otherwise.** Adding one asks nothing about workspaces. Restricting it is the workspace's job, in its rules, as for agents.
- The agents a workspace allows can be accounts as well as agents: `silt workspace policy Work --agents claude,agy:acme`. A bare `agy` allows every account of Antigravity, including ones added later, and `agy:acme` allows that one only. An org's rules intersect with the workspace's account by account, as they already do agent by agent.
- Each workspace has a default account per agent (`silt workspace account Work agy:acme`).
- The rules apply wherever an agent is started, as in ADR 0065: the terminal, the web UI, the hosted app, phones, asks and judges.

**When an agent starts, Silt picks one account** for it:
1. the account named (`silt agy --account acme`, or the picker);
2. else the workspace's default for that agent;
3. else the agent's only account the workspace allows;
4. else its `default` account, if allowed;
5. else it refuses, naming the accounts it could use.

An account the rules don't allow is refused, with the rule's reason, just as an agent is today.

**A session records its account.**
- A new `ConvOp`, `SessionAccount { session, account }`, appended after the others as deltas name their variants by position, carries the account's name, `acme`, never its home or its sign-in. A session with none ran on its agent's `default` account. This changes the wire format, so `PROTOCOL` goes to 36.
- Resuming or forking a session uses the same account, since the agent's transcript lives in that account's home.
- Another machine maps the name to its own account of that agent with the same name. If it has none, resuming offers two things: add and sign in to that account here, or continue on another account the workspace allows. Continuing on another account starts the agent primed from the history, as Silt already does where the agent's own transcript isn't there.
- Accounts themselves don't sync. Each machine signs in for itself, and the name is all that links two machines' accounts.

**What the sandbox gives the agent.** In Silt's sandbox, the account's home is the agent's own folder. An isolated workspace also hides every other account's home, as it already hides other workspaces' folders.

**Everything that went by agent goes by account.**
- **Sign-in** from a thread's card or `silt account sign-in agy:acme` runs the agent's own sign-in with that account's home. Today a sign-in from the web UI gets none of the workspace's `env`. A sandboxed agent's own sign-in folder (`sandbox-sign-ins/<agent>`) becomes one per account.
- **Settings signs an account in without a thread.** Silt remembers the ways each agent offered to sign in when one last asked, in any thread, and runs a terminal one for the account in a pseudo-terminal, as a thread's card does, showing its link and code in the account's row. Claude Code's is known before it ever asks. An agent Silt hasn't seen ask yet, or that signs in only by itself, signs in once in a thread on that account.
- **Plan usage** is cached per account, as it's already cached per home. The composer shows the usage of the account the thread runs on, and New thread the usage of the account it would start. Copilot's usage for an account reads the GitHub token of the login its own `config.json` names, from the keyring where Copilot keeps it, and never the machine's.
- **Memory** stays the person's (ADR 0137). The shared project store stays in the workspace's default Claude Code account, whichever account a run uses, so it's where it was before accounts.
- **Auto's judge** may be an account (`agy:acme`). A bare agent picks its account by the same steps as an ask, below.

**Asks name accounts too** (ADR 0120). An asked agent runs in a thread forked from its caller's, so in the caller's workspace, and nobody is there to pick an account or sign in:
- **`silt_askable` lists accounts.** Each account both the Agents rule and "Agents they may ask" allow gets an entry of its own, `agy:acme`, named "Google Antigravity · Acme". An agent with one such account keeps its bare id, so an agent in a workspace with one account each sees the list it sees today. Today `silt_askable` filters by "Agents they may ask" alone and `silt_ask` checks both rules; with accounts both check both.
- **An ask's account comes from its caller.** `silt_ask` with a bare agent takes, in order: the account of that agent named the same as the caller's own (`claude:acme` for a thread on `agy:acme`); else the steps any start takes. An ask from work therefore stays on work's accounts, even where a workspace allows both. Naming an account (`agy:default`) picks that one, if the rules allow it.
- **Models and effort levels are the account's.** Plans differ (a Max plan, a company's key), so what an account offered when it last ran is kept apart from its agent's, the picker offers that account's, and `silt_askable` shows that account's.
- **An account that isn't signed in is refused, not signed in.** `silt_askable` marks it, and `silt_ask` refuses with the command that signs it in, so the asking agent can tell the person or ask another account.
- **The asked thread records its account**, as any session does. A follow-up (`to`) goes on the same account, the ask's card shows its tinted icon, and its usage counts against that account's plan.
- "Agents they may ask" lists accounts as chips of their own, as the Agents rule does.

**Existing agent homes become accounts.** When Silt first starts with this, each home variable in a workspace's `env` becomes an account, named after the workspace and pointing at the same folder. That account becomes the workspace's default for its agent, and the variable leaves the `env`. Other variables stay in `env`.

**The commands:**
- `silt account add agy:acme --label Acme [--colour slate] [--home <folder>] [--key | --key-command <command>] [--key-variable <name>]`, and `silt account key agy:acme` for a new key;
- `silt account list`, `silt account sign-in agy:acme`, `silt account remove agy:acme`;
- `silt <agent> --account <name>`;
- `silt workspace account <workspace> <agent>:<name>`, to set a workspace's default account.

**How it looks.**
- **Where space is short, an account is its icon's colour.** The composer's and New thread's agent chip and the marks in thread lists show only the tinted icon, with the account's name in the tooltip (this extends ADR 0114's agents shown by their marks).
- **Where an account is chosen or set, it's the tinted icon and its name.** The picker's rows, Settings and the rules show both, and an account a workspace's rules refuse is greyed out in the picker with the reason.
- Settings gets an Agent accounts page under You, listing each agent's accounts with their sign-in state, folder, where they're the default, and plan usage, and buttons to add, sign in and remove.
- Settings › Workspaces' Agent accounts section picks the workspace's default account per agent. The rest of its variables stay below that, as Other variables.
- The Agents rule lists each account of an agent with more than one as a chip of its own, and an agent with one as a chip of the agent. With every account of an agent ticked, the rule saves the bare agent, so accounts added to it later are allowed there too; with some ticked, it saves those accounts.

**Antigravity's terms.** The guide stops treating every second Google account as forbidden. It says that Google's terms forbid sharing or pooling an account between people, and rotating several consumer accounts. It also says that a personal account beside one your employer provides is a different case, and that your employer's agreement is the one to check. Silt doesn't police which accounts are signed in.

## Consequences
- Work and personal sign-ins can be kept apart with a rule that's enforced, not a variable that's easy to miss. Every thread shows which account it ran on.
- Antigravity can run on several accounts, which no workspace setting allowed before.
- A session handed to another machine needs an account of the same name there. Without one, it continues primed rather than resumed.
- Agents that keep their sign-in in the OS keyring get a second account only with a key, until each is checked on real machines.
- `accounts.json` adds one more place an agent's home can be, so every adapter path that read `$HOME` alone has to read accounts too. Tests on the fake agents cover each adapter's paths with two accounts.
- The protocol bump means every machine and the server update together.

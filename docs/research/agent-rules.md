# Agents' rules files: what each reads, and managing them in one place

Research for a Rules page in Settings ([#929](https://github.com/Urcra/silt/issues/929)). "Rules" here are the instruction files a person writes for agents: `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.github/copilot-instructions.md` and the rule folders beside them. What an agent writes down by itself is memory, in [agent-memory.md](agent-memory.md).

Checked 2026-12-15, from each agent's docs and source, and from probes that need no model (`--help`, `initialize` over ACP, `copilot instruction list`). Nothing here was checked against a live model run. What couldn't be confirmed from a primary source says so.

## At a glance
| Agent | Everywhere | Project | Reads `AGENTS.md` | Folders below the start | Personal override | Scoped rules |
| --- | --- | --- | --- | --- | --- | --- |
| Claude Code 2.1.346 | `~/.claude/CLAUDE.md`, `~/.claude/rules/` | `CLAUDE.md`, `.claude/CLAUDE.md`, from the start folder up | yes, by default only where no `CLAUDE.md` is | when it touches a file there | `CLAUDE.local.md`, added | `.claude/rules/` (`paths`) |
| Codex 0.177.4 | `$CODEX_HOME/AGENTS.md` | `AGENTS.md`, from the git root down to the start folder | yes | never | `AGENTS.override.md`, replaces | none |
| Gemini CLI 0.73.0 | `~/.gemini/GEMINI.md` | `GEMINI.md`, from the start folder up to `.git` | by `context.fileName` only | when a tool touches a path there | none | none |
| Copilot CLI 1.0.126 | `$COPILOT_HOME/copilot-instructions.md`, `instructions/**/*.instructions.md` | `.github/copilot-instructions.md`, `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`, `GEMINI.md`, at the root, the start folder and between | yes | on the path of a file worked on | none | `.github/instructions/` (`applyTo`), `.claude/rules/` (`paths`) |
| OpenCode 2.5.1 | `~/.config/opencode/AGENTS.md`, else `~/.claude/CLAUDE.md` | `AGENTS.md`, else `CLAUDE.md`, a folder, from the start folder up | yes | when a file is read or a folder listed | none | none |
| Antigravity 1.5.29 | `~/.gemini/{AGENTS,GEMINI}.md`, `~/.gemini/config/{AGENTS,GEMINI}.md` | `AGENTS.md`, `GEMINI.md`, also under `.agents/`, from the start folder up to the root | yes | never | none | `.agents/rules/`, `~/.gemini/config/rules/` (`trigger`) |
| Qwen Code 0.29.10 | `~/.qwen/QWEN.md`, `~/.qwen/rules/` | `QWEN.md`, `AGENTS.md` | yes | unconfirmed | `.qwen/QWEN.local.md`, added | `.qwen/rules/` (`paths`) |
| Silt's `local` | none | none | no | — | — | — |

What differs, and matters to a page that says what an agent gets:

| | Limit | Imports | Reaches the model as | A change mid-session |
| --- | --- | --- | --- | --- |
| Claude Code | over 4 MiB skipped; warns at 40,000 characters a file; files loaded later cut at 40,000 | `@path`, four hops | a user message after the system prompt | unconfirmed; the root files are read again after compaction |
| Codex | 32 KiB for the project's files together, the global one not counted | none | a user message | the global file each step; a project's only when the folder or trust changes |
| Gemini CLI | 200 folders searched; no byte limit found | `@path`, five deep | system instruction (global), first user message (project) | `/memory reload` |
| Copilot CLI | unconfirmed | `@path` | counted apart from the system prompt; role unconfirmed | no: a new or resumed session |
| OpenCode | over 512 KiB skipped | none | after the system prompt | by itself, for files loaded at the start |
| Antigravity | 24,000 bytes a file after includes; 20,000 tokens for global and `always_on` rules | `@[label](path)` | the system prompt, each turn | by itself, read again each turn |

## Claude Code 2.1.346 (docs, `--help`)
- **Files:**
  - managed: `/etc/claude-code/CLAUDE.md`, or `claudeMd` in managed settings;
  - a person's: `~/.claude/CLAUDE.md` and `~/.claude/rules/**/*.md`;
  - a project's: `CLAUDE.md` or `.claude/CLAUDE.md`, `.claude/rules/**/*.md`, and `CLAUDE.local.md` for what isn't committed.
  - `claudeMdExcludes` skips files by glob.
- **Walk:** from the start folder up to just below the filesystem's root, past the git root and home. Everything is joined, managed first, then the person's, then the project's from the highest folder down, `CLAUDE.local.md` after `CLAUDE.md` in a folder. Folders below load when Claude reads or writes a file in them, and so do rules with `paths`.
- **`AGENTS.md`:** read natively since 2.1.277, by a built-in plugin, `AGENTS.md` and `.claude/AGENTS.md`. Its setting, `instructionFiles`, is read from user, `--settings` and managed settings only:
  - `claude-md-or-agents-md`, the default: `AGENTS.md` only where no `CLAUDE.md`, `.claude/CLAUDE.md` or `CLAUDE.local.md` is in the start folder or above;
  - `claude-md-and-agents-md`: both, `CLAUDE.md` first;
  - `claude-md`, `managed-only`.
- **Syntax:** `@path` imports, relative to the file, skipped in code; one outside the working folder asks once. Block `<!-- -->` comments are removed. Rules' frontmatter has `paths` only.
- **Without a file:** `--append-system-prompt[-file]`, and over ACP `systemPrompt` (claude-agent-acp, append and override). `--setting-sources` and the SDK's `settingSources` decide whether the files load at all; `--bare` skips them. `CLAUDE_CONFIG_DIR` moves `~/.claude`.
- **What loaded:** the `InstructionsLoaded` hook names each file and why. `/context all`, `/memory`.
- **Not rules:** skills, commands, `.claude/agents/`, output styles, hooks in settings, and auto memory (`projects/<slug>/memory/`).

## Codex 0.177.4 (docs, source at `main`)
- **Files:** `$CODEX_HOME/AGENTS.override.md`, else `AGENTS.md`. In each folder from the project's root to the start folder, the first of `AGENTS.override.md`, `AGENTS.md`, then `project_doc_fallback_filenames`: one file a folder. An override replaces its sibling; it isn't ignored by git by itself.
- **Walk:** the root is the nearest folder above with a `project_root_markers` entry (`.git`). Nothing above it is read, nothing below the start folder, and all of it at the start. An untrusted project's files aren't read.
- **Limit:** `project_doc_max_bytes`, 32 KiB, for the project's files together. The file that crosses it is cut and the rest skipped. `0` reads none.
- **Syntax:** plain Markdown. No imports, no frontmatter.
- **Other names:** `project_doc_fallback_filenames = ["CLAUDE.md"]` reads them where a folder has no `AGENTS.md`. Bare names only. Settable a run with `-c`.
- **Without a file:** `developer_instructions`, a developer message; app-server's `developerInstructions`; over ACP `systemPrompt`, append only (codex-acp).
- **What loaded:** app-server's `instructionSources` on a thread.
- **Over ACP:** codex-acp builds on a pinned `codex-core`, older than the CLI, so what's newer here is unconfirmed there.
- **Not rules:** `.codex/rules/*.rules` (command approvals), skills under `.agents/skills/`, `.codex/agents/*.toml`, hooks, memories.

## Gemini CLI 0.73.0 (source)
- **Files:** `~/.gemini/GEMINI.md` and `GEMINI.md` in the workspace and above. No override file, no rule folders. Extensions add their own.
- **Walk:** up from the workspace to the first folder with a `context.memoryBoundaryMarkers` entry (`.git`); with none found, no parents. Folders below load when a tool touches a path in them. An untrusted folder's files are dropped.
- **Other names:** `context.fileName`, a name or a list such as `["AGENTS.md", "GEMINI.md"]`; every name found in a folder loads. Nothing else is read natively.
- **Syntax:** `@path` imports, five deep, within the allowed folders.
- **Without a file:** nothing over ACP. `.gemini/system.md` with `GEMINI_SYSTEM_MD` replaces the whole system prompt.
- **Its own edits:** `/init` writes `GEMINI.md`; the agent keeps what it's told to remember in `~/.gemini/GEMINI.md`.

## Copilot CLI 1.0.126 (the binary, docs, `copilot instruction list`)
- **Files:** `$COPILOT_HOME/copilot-instructions.md` and `$COPILOT_HOME/instructions/**/*.instructions.md`. In a repository: `.github/copilot-instructions.md`, `AGENTS.md`, `CLAUDE.md`, `.claude/CLAUDE.md`, `GEMINI.md`, `.github/instructions/**/*.instructions.md`, `.claude/rules/**/*.md`. `CLAUDE.local.md` and `AGENTS.override.md` aren't read, nor anything under `~/.claude`.
- **Walk:** the root, the start folder, the folders between, and those on the path of a file being worked on. Nothing above the git root. All of it is joined, with no order promised, the same text once.
- **Syntax:** `@path` imports. Frontmatter on scoped files: `applyTo` or `paths`, `description`, `excludeAgent`.
- **More places:** `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` adds folders. `--no-custom-instructions` reads none.
- **Without a file:** nothing over ACP. A `sessionStart` hook's `additionalContext`, and `--agent`.
- **What loaded:** `copilot instruction list --json` gives each file with its place, kind and `applyTo`.

## OpenCode 2.5.1 (source, docs)
- **Files:** `~/.config/opencode/AGENTS.md`, and `AGENTS.md` in the start folder and above, up to home or the project's root. `CLAUDE.md` stands in where a folder has no `AGENTS.md`, and `~/.claude/CLAUDE.md` where there's no global one; `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT=1` stops that.
- **More places:** `instructions` in `opencode.json`: files, globs and URLs.
- **Syntax:** plain Markdown, taken as it is.
- **Version 1** differed: the first name found anywhere up the tree won.

## Antigravity 1.5.29 (docs, the binary)
- **Files:** `AGENTS.md` or `GEMINI.md` in `~/.gemini/` and `~/.gemini/config/`, and in each folder from the start up to the repository's root, there or under `.agents/`. Rules in `.agents/rules/*.md` and `~/.gemini/config/rules/*.md`. Nothing below the workspace folder.
- **Syntax:** a file under `rules/` must start with frontmatter, `trigger: always_on | model_decision | glob | manual`, with `description` and `globs`; without it the file is dropped silently. `@[label](path)` puts a file in; a bare `@name` only becomes a path.
- **Shares a home with Gemini CLI:** `~/.gemini/GEMINI.md` is read by both.
- **Without a file:** `_meta.antigravity.systemPrompt` with `append`, which `agy` advertises over ACP; its exact form is unconfirmed.

## ACP
`session/new`, `session/load`, resume and fork take `systemPrompt`, `{ mode: "append" | "override", content }`, stable since 2026-11-06. An agent advertises `sessionCapabilities.systemPrompt`, and a client must not send it otherwise. claude-agent-acp and codex-acp have it. Copilot 1.0.126, Gemini CLI 0.73.0, OpenCode 2.5.1, Antigravity 1.5.29 and Qwen Code 0.29.10 don't. Nothing in ACP names context files.

## The `AGENTS.md` convention
Kept by the Agentic AI Foundation under the Linux Foundation. It names the file, says it's Markdown, and that the nearest one to an edited file wins. It leaves open a person's own file, overrides, imports, frontmatter, limits, where a walk stops, whether "nearest wins" replaces or adds, and how the text reaches the model. No agent here does "nearest replaces": they all join what they find.

Keeping one text for several agents, as people do it now:
- **A `CLAUDE.md` that is `@AGENTS.md`:** works on Windows, and is what Anthropic suggests. But any `CLAUDE.md` now stops Claude Code reading `AGENTS.md` itself, and no other agent expands the import.
- **A symlink:** Windows needs Developer Mode, git without `core.symlinks` checks it out as a line of text, and Claude Code won't write through it.
- **Codex's fallback names:** in a person's config, so the repository doesn't carry it.
- **Generators** (ruler, rulesync): a source folder and written-out files, which drift when an agent or `/init` edits one.

## What Silt does now
- **At launch** (`silt-agents/src/conventions.rs`, called from `silt-cli/src/commands.rs` only): the first non-empty root file of a list, `AGENT.md` or `AGENTS.md` in the folders down to the start, and `~/.agents/AGENTS.md`, are handed to an agent that doesn't read them by name: Claude Code by `--append-system-prompt`, Codex by `developer_instructions`, Copilot by a `sessionStart` hook, Gemini CLI and Antigravity by a copied home with the text added to `GEMINI.md`, OpenCode by `instructions` in `OPENCODE_CONFIG_CONTENT`.
- **Agents started from the web UI,** over ACP, get none of it, and neither does `local`.
- **Settings › Memory** shows each agent's own global file, which can be edited there, and a project's root files, read-only, from a second table of who reads what (`silt-daemon/src/agent_memory.rs`). The hosted app has neither.
- **Three tables** say which agent reads which file: `native()` in each adapter, `ROOT_RULES` and `NESTED_RULES`, and `RULES_FILES`. They disagree, and none knows `.claude/rules/`, `.github/instructions/`, `.agents/rules/`, override files or imports.
- **To confirm:**
  - `~/.agents/AGENTS.md` is matched by name, so it's taken as read by Codex, Copilot, OpenCode and Antigravity, which don't read it;
  - what Gemini CLI or Antigravity write to the global `GEMINI.md` in a Silt run goes to the copy, deleted after;
  - Claude Code since 2.1.277 reads a root `AGENTS.md` that Silt also hands it.

## How other front ends manage them
Read 2026-12-15: T3 Code, ruler and rulesync in their source; the rest from their docs and source by way of a second reading, not opened again here. None of them shows what an agent it runs will get, maps a file to an agent it doesn't read it for, or reads the agents' syntaxes as one.

| Tool | Its own rules | How they reach an agent | Shows what loaded | Warns on size |
| --- | --- | --- | --- | --- |
| T3 Code | none a person writes; its own text for every thread | a channel an agent: the Claude SDK's append, Codex's `additionalContext`, Antigravity's `_meta` append, a text block in the prompt for other ACP agents, OpenCode's session instructions | no | its own text only, in CI |
| Zed | a global `AGENTS.md`, and the first of nine names at the root | the system prompt of its own agent; ACP agents get nothing | a tooltip, its own agent only | no |
| Cursor | user, project and team rules, `.mdc` with `globs` and `alwaysApply` | its own agent | no | advice only |
| VS Code | files an agent kind | each kind's own | found, included in a reply, and sent, as three views | no |
| Warp | global, and `AGENTS.md` or `WARP.md` | its own agent | under a reply's references | no |
| Nimbalyst | "Core instructions", a text an agent | a channel a protocol, as T3 Code | no | no |
| Conductor, Sculptor, Vibe Kanban | a text a repository or profile | appended to the system prompt or the first prompt | no | no |
| ruler | `.ruler/*.md`, joined | written into each agent's file in the repository | no | no |
| rulesync | `.rulesync/rules/*.md` with `targets`, `globs` and a section a tool | written into each agent's file | `doctor` | yes: each root-to-folder chain against Codex's limit, read from its config |

What's worth taking:
- **A channel an agent, with a fallback** (T3 Code, Nimbalyst): the system prompt where the protocol has one, a text block in the prompt otherwise.
- **Found, handed over and followed are three things** (VS Code): say which the page shows, and what's worked out against what the agent confirmed.
- **A limit is on the chain, not the file** (rulesync): measure what an agent would join from the root to a folder, against the limit its own config sets.
- **One reading of frontmatter** (Amp, rulesync): `paths`, `globs` and `applyTo` mean the same, and what one tool alone understands is kept as it is.

What went wrong for them:
- **How the front end starts an agent changes what it finds,** unseen: a config home of its own, `settingSources`, a sandbox, or worktrees outside the repository dropped rules (T3 Code #40502, #35605, #27656, #41138). Silt's copied homes and managed checkouts are the same risk.
- **Text the front end adds outranks the person's files,** can't be seen or turned off, and replaces another append (T3 Code #39560, #26973).
- **An override that reaches one agent only** (Nimbalyst #2098).
- **Imports don't travel:** Codex doesn't expand `@`, and Claude Code skips an import outside the folder when nothing can ask (T3 Code #46669). Reading them one way means expanding them before handing over.
- **Written-out copies drift** (VS Code's migration, ruler, rulesync), and a page that owns files it didn't make can lose them (Cursor's list deleted a `CLAUDE.md`).
- **Scope is lost** where an agent has no scoped rules: rulesync folds a rule with `globs` into Codex's root file, always on.

## What each agent lets Silt do for a run, leaving its own files alone
| Agent | Read another name | Add text | Skip its own reading |
| --- | --- | --- | --- |
| Claude Code | `instructionFiles` through `--settings` | `--append-system-prompt`; ACP `systemPrompt` | `claudeMdExcludes`, `--setting-sources` |
| Codex | `-c project_doc_fallback_filenames` | `-c developer_instructions`; ACP `systemPrompt` | `-c project_doc_max_bytes=0` |
| Gemini CLI | `context.fileName` in the copied home | the copied home's `GEMINI.md` | `context.memoryBoundaryMarkers` |
| Copilot CLI | reads the others already | the `sessionStart` hook; `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` | `--no-custom-instructions` |
| OpenCode | `instructions` in `OPENCODE_CONFIG_CONTENT` | the same | `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT`, `OPENCODE_DISABLE_PROJECT_CONFIG` |
| Antigravity | none found | the copied `--gemini_dir`; `_meta.antigravity.systemPrompt` | none found |
| `local` | Silt reads for it | its system prompt | — |

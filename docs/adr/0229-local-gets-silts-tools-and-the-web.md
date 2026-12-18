# 0229: Silt's own agent gets Silt's tools and the web

- Status: accepted
- Date: 2026-12-17
- Amends: [ADR 0092](0092-local-models.md) (`local`'s tools, and what Local only says about the network)

## Context
`local`, Silt's own agent on a local model, had seven tools: read, list, glob, grep, edit, write and run. Two gaps showed as soon as it ran on a real model (Qwen4-35B-A3B on an RTX 5090, [#142](https://github.com/Urcra/silt/issues/142)):
- **None of Silt's tools.** The daemon passes `local` `silt mcp` in its session's MCP servers, as every agent gets, but `local` had no MCP client, so it had no history search across compaction, no asking another agent, no memory and no plugins' tools ([#564](https://github.com/Urcra/silt/issues/564)).
- **No web.** Asked to look something up, it fell back to `curl` through `run` ([#569](https://github.com/Urcra/silt/issues/569)).

How other harnesses give a local model the web was surveyed on 2026-12-17 (`docs/research/local-harnesses.md`):
- **Most that work without setup search keylessly.** Unsloth Studio uses the `ddgs` metasearch library, Crush and Goose DuckDuckGo, and Jan and OpenCode Exa's keyless endpoint.
- **Some give a local model no search at all.** Qwen Code drops its search tool on local models. Cline, LM Studio, pi and llama.cpp have none.
- **Every one keeps search and fetch as separate tools.** Search returns titles, addresses and snippets; fetch returns the page.
- **Fetch returns text, capped, with no model summarizing it.** Qwen Code is the exception, and on a local model its summary is the same model reading the page twice.
- **Few refuse private addresses.** Unsloth Studio and Open WebUI do.

llama.cpp gives an API client none of this. Its browser tools, MCP client, permission modes and auto-compaction live in its own web app, and its server-side tools sit behind an endpoint it tells other applications not to use.

## Decision
**`local` is an MCP client for the servers its session is given.**
- It starts them with the session, over stdio or Streamable HTTP, and offers their tools beside its own. Each keeps the name its server gives it, unless that clashes with another tool's, when it becomes `<server>_<tool>`.
- Permissions: a tool its server marks as only reading (`readOnlyHint`) runs as a read does; the rest are asked for as a command is.
- The servers' instructions go in the system prompt, as other agents' harnesses put them.

**Tools that would crowd a small context are found, not offered.**
- Every definition goes with every request, and `silt mcp` alone has dozens. When all of them would take more than an eighth of the model's context, a core set is offered whole: history, `silt_ask`, memory and skills. The rest are reached through `find_tools`, which lists matches with their arguments, and `call_tool`, which calls one.
- Either way the offered set stays the same for the whole session, so llama.cpp's prompt cache keeps the prefix.

**`web_search` defaults to DuckDuckGo, which needs no key.**
- The person can choose a SearXNG instance they run, Brave Search, Tavily, or no search, in Settings › Local models. This machine keeps the choice in `local-web.json` and the search APIs' keys in the keyring.
- A run of `local` gets it in `SILT_LOCAL_WEB_SEARCH`: DuckDuckGo when it's unset, and no `web_search` at all when it says off or a provider lacks what it needs, such as its key.
- When DuckDuckGo refuses a search, `local` says so and how to set another provider.

**`web_fetch` returns a page as Markdown, sized to the context.**
- It returns the page's readable part, with an offset to read the rest. Only textual types are taken, and nothing summarizes the page.
- Without a proxy, it refuses addresses that aren't public, checks every redirect, and connects only to the address it checked.
- With the environment's proxy, as a sandboxed run has, the fetch goes through the proxy, which decides.
- It's asked for as a command is, showing the address.

**In a Local only workspace, `local` doesn't search the web.** A search sends what the agent is working on to a search engine, which Local only promises won't happen. Fetching stays available there as #569 decided: it goes to an address the agent names, as `curl` through `run` already could, and the sandbox and the permission prompt are what stop it (ADR 0093).

**`local` is told where it runs.** The system prompt names its model, the project folder, the OS and the day, which changes at most daily so the prefix stays cached.

**The person sees how it runs.**
- `local` sends llama-server's own timing with its usage update (`_meta.silt.tokensPerSecond`), and the status line shows it beside the context.
- Its compactions are read from its session file, as other agents' are from their logs, and show in the thread.

## Consequences
- `local` can search history across compaction, ask agents on other harnesses, and use the plugins and MCP servers a workspace gives its agents, as ADR 0092 meant it to.
- With a small context, a tool outside the core set costs the model one extra step, `find_tools`, before its first use.
- DuckDuckGo may refuse automated searches at times. The setting to choose SearXNG or a search API is one click away, and `local` says when it happens.
- A search API's key reaches `local`'s process, though never the model. A sandboxed run of `local` would put it behind the gateway's credentials instead (ADR 0093), when `local` runs in one.

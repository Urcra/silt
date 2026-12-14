# 0215: A sandboxed Claude signs in for itself

- Status: accepted
- Date: 2026-12-14
- Amends: [ADR 0167](0167-a-sandboxed-claude-signs-in-with-a-token-silt-keeps.md) (reversed: Silt no longer keeps a token), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md) (the agent's own sign-in in a sandbox), [ADR 0056](0056-signing-an-agent-in-from-the-web-ui.md) (the sign-in a card runs in a sandbox)
- Builds on: [ADR 0106](0106-silt-s-sandbox-guards-against-an-eager-agent.md) (what the sandbox is for), [ADR 0170](0170-a-person-may-hand-a-credential-to-the-agent.md) (credentials the agent holds, marked so)

## Context
ADR 0167 has the card run `claude setup-token` for a sandboxed Claude. Silt reads the token it prints, keeps it in `kept-sign-ins/claude`, and the gateway adds it to the agent's requests to `api.anthropic.com`.

Claude Code's legal page (code.claude.com, `legal-and-compliance`, read on 2026-12-14) says third-party developers "may not collect, store, or intermediate Claude.ai credentials or session tokens — sign-in to a Claude account must complete through Anthropic's own flow". It also doesn't permit "to route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users". The Usage Policy of 2026-12-08 adds "Resell, proxy, or otherwise provide access to Claude … including services that route requests through consumer subscriptions". The text has no exception for local, open-source software. What it does allow is "an end user … signing in to the unmodified Claude Code binary with their own Claude subscription". ADR 0167 is what this forbids, read literally: Silt reads, stores and injects the token. The terms review in `docs/research/cloud-sessions.md` ("What the terms allow", condition 4) found it the most exposed thing Silt does.

What Claude Code 2.1.346 documents:
- **`CLAUDE_CONFIG_DIR`** moves its settings, sessions and plugins. Its sign-in moves too: on Linux it's `.credentials.json` in that folder, mode 0600. On macOS it's a Keychain entry keyed to the folder, with the file there as the fallback (`authentication`). `claude auth login` and `/login` store it there.
- **Its own Bash sandbox** hides "its sign-in token files" from sandboxed commands (`sandbox-reference`), but only commands. "Claude's Read tool, unsandboxed retries, and other things that run outside the sandbox can still read these locations." The sandbox is off unless turned on. On Linux it needs bubblewrap to start inside Silt's, and Silt's sandbox refuses nested user namespaces unless a workspace allows them (`--disable-userns`). When it can't start, Claude Code runs commands unsandboxed unless `failIfUnavailable` is set. It also says: "Bash sandboxing isn't a security boundary."
- **`Read` and `Edit` deny rules** cover its file tools, and commands it can analyse such as `cat`, `head` and `sed`. "In Bash, some commands can still read or change a denied file", such as a script that opens the file itself (`permissions`).
- **A gateway** that passes subscription traffic on "must forward `Authorization` and the OAuth capability in `anthropic-beta`" unchanged (`llm-gateway`, `llm-gateway-protocol`).

Claude Code has to read its sign-in to use it, and its commands run as the same user in the same sandbox. Silt's bubblewrap can't show the file to the one and hide it from the others. Only Claude Code's own sandbox draws that line, and it is off by default and usually can't start inside Silt's.

## Decision
**A sandboxed Claude signs in for itself, through Claude Code's own flow, to a config folder of its own. Silt never reads, keeps or adds its token.**
- **A folder of its own.** For each sandboxed run, Silt sets `CLAUDE_CONFIG_DIR` to `sandbox-sign-ins/claude-code` in its data folder and mounts it writable. Every other sandbox and agent still has the data folder hidden. The folder links to everything in the person's own Claude folder except the sign-in (`.credentials.json`, the global `.claude.json`, and lock files). So settings, plugins, `CLAUDE.md` and sessions are the person's, read-only where ADR 0093 pins them, and capture reads the sessions where it always has. The person's own `.credentials.json` stays hidden, as before. An agent says which variable gives it such a folder (`Agent::own_config`, replacing `Agent::kept_sign_in`). Only Claude has one for now.
- **The card runs `auth login`.** In a sandbox, *Claude Subscription* runs Claude Code's `auth login --claudeai`, as it does outside one, with `CLAUDE_CONFIG_DIR` set to that folder. The card shows Claude's own page and passes the pasted code to Claude Code, as before. Claude Code stores what it gets. Silt reads nothing it prints but the link and the code to show. A token on the screen is still cut out of what the card shows. *Anthropic Console* works the same way. `/login` in a sandboxed terminal run lands in the same folder.
- **The gateway adds no sign-in.** It adds a model key only from the run's own variables (`ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, `CLAUDE_CODE_OAUTH_TOKEN`), as ADR 0093 did, and the sandbox holds a placeholder for it. Without one, it passes the request's own headers through unread, `Authorization` and `anthropic-beta` included, as Claude Code's gateway docs ask.
- **The agent is told not to read it, but can.** A session Silt starts gets `Read` and `Edit` deny rules for the folder's `.credentials.json`, and a `sandbox.filesystem.denyRead` for when Claude Code's own sandbox runs. These stop the agent reading it by accident. They don't stop a command that sets out to read it, and Silt's sandbox can't. The card says so before the person signs in: *commands Claude runs in the sandbox can read this sign-in*. It also says how to keep the sign-in out: an API key in the workspace's environment.
- **Not an API key by default.** The issue offered that instead. We don't choose it:
  - Requiring a key takes the sandbox from everyone on a subscription, which is most people (ADR 0167's context).
  - The sign-in is the person's own, made by them through Anthropic's flow, for their own unmodified Claude Code. It's what the legal page allows.
  - Silt's sandbox guards against an eager agent, not a hostile one (ADR 0106). The network still bounds where it can go: through Silt's gateway, only the workspace's hosts and the model's.
  - A person who wants it kept out gives the workspace a key, and the card says how.
- **Migration.** At its start, the daemon deletes every `kept-sign-ins/<agent>` file and the folder, and notes the agent (`sandbox-sign-ins/<agent>.asked-again`, beside the folder, outside the sandbox). The next sandboxed run finds no sign-in, and the card asks once, saying why (`SignInAsked.asked_again`). A sign-in from the card clears the note. `SignInAsked.sandboxed` tells the card to show its sandbox words. Both fields are additive, so `PROTOCOL` stays.

## Consequences
- Silt stores, reads and adds no Claude.ai credential. The sign-in is made by Claude Code's own flow and kept by Claude Code, in a folder Silt only makes and mounts.
- A sandboxed Claude on a subscription can read its own sign-in, and a command could send it anywhere the run's network reaches. Under ADR 0167 the agent never held it. That cost is said where the person signs in, and an API key in the workspace avoids it. With full internet the reach is wider, as for every credential the agent holds (ADR 0170).
- The sandbox's sign-in is apart from the person's own. Signing in or out in a terminal doesn't change it, and it isn't refreshed by their other Claude Code. Claude Code refreshes it itself, in that folder, so no year-long token expires.
- One sandbox folder serves every workspace on the machine. Workspaces signed in to different accounts would need a folder each, which waits for someone needing it.
- The global `.claude.json` isn't linked, so MCP servers in the person's user scope aren't in a sandboxed run. Silt gives its own servers through ACP.
- A full sign-in, unlike `setup-token`'s inference-only token, so Claude Code features that need one work in the sandbox.
- The deny rules reach ACP sessions only. A sandboxed terminal run (`silt claude`) gets the folder but not the rules yet.
- On macOS, Claude Code keeps the sign-in in a Keychain entry keyed to the folder when Seatbelt lets it, else in the folder's file.

# 0172: A server is one org, with its policy and what reaches it

- Status: accepted
- Date: 2026-12-10
- Amends: [ADR 0013](0013-accounts-orgs-and-self-hosting.md) (orgs, their owners, project placement and `default`), [ADR 0032](0032-several-servers-and-local-projects.md) (orgs on a server, and what a server takes), [ADR 0065](0065-workspaces.md) (an org's policy, workspaces bound to an org, one cap on presets)
- Builds on: [ADR 0009](0009-sync-and-handoff.md), [ADR 0026](0026-hosted-mode-and-remote-control.md), [ADR 0068](0068-artifacts.md), [ADR 0093](0093-silt-sandboxes-the-agents-it-starts.md)

## Context
Orgs came with accounts (ADR 0013) and were left alone while capture, sync and the agents' side settled. They model a hosted service rather than a company:
- **Many orgs per server.** Every account joins `default`, a project joins its first pusher's first org, and owners move it with `silt project move`. On a server shared by several orgs, new projects land in `default`, where everyone sees them.
- **Members choose what the org covers.** An org's policy (ADR 0065) applies only in a workspace the member bound to the org. An org's repository put in a personal workspace escapes it.
- **Binding to an org means syncing to it.** Nothing lets a company set rules for its people's agents without also receiving their threads. Nothing on the server limits what members push.
- **One cap on presets.** A company that lets agents act freely inside Silt's sandbox, but not outside it, can't say so.
- **Running an org takes the host.** Invites, accounts and passwords are `silt server` commands on the server's host. Only members, teams and the policy are in the web UI.
- **Teams narrow who sees a project's threads.** That matters only once threads sync, which most companies don't need first.

What companies need first is narrower: rules for the agents their people run, kept in force on every member's machine, with the company choosing what, if anything, reaches its server.

Nobody runs orgs yet, so this needs no migration.

## Decision
### A server is one org
- **Roles: admins and members.** Today's `admin` flag is the admin role. `silt server init` makes the first admin; the host's `silt server` commands stay, as a way back in.
- **Admins run the org from the web UI:** Settings › Server, in the daemon's web UI and the hosted app, where Settings › Orgs was. Its sections:
  - **Members.** Removing a member revokes their devices and browser sessions.
  - **Invites.** An expiring link that makes an account and signs it in, whatever the sign-up policy.
  - **Accounts.** Disable, sign out everywhere, reset a password.
  - **Machines.** Each member's devices, and whether each runs the current policy. When each was last seen shows only if an admin turns on **Show when machines were last seen**, which is off by default: when someone works is their own business.
  - **Policy**, **Claimed projects** (below) and **Sync**.
- **The server holds what orgs did:** its name, policy and default visibility, and whether read-only links are allowed.
- **Visibility is `private` or `org`,** and `org` means everyone on the server.
- **Gone:**
  - the `orgs` and `org_members` tables;
  - `silt org create|add|remove`: `silt org` keeps `show`, `name`, `default` and `policy` for the server's one org, and admins are made with `silt server user admin` until the admin API comes;
  - `silt project move` and project placement;
  - the `default` org;
  - teams, `silt team` and the `team:<name>` visibility, for now;
  - workspaces' `--org`, and the org level of the web UI's workspace switcher.
- **Someone in several orgs signs in to several servers**, which ADR 0032 already allows.

### Joining an org makes its workspace
- **Signing in to a server makes a workspace for it,** named after the server's org and bound to it. It's shown in the web UI's workspace switcher like any other. Every server gets its own, the first one included. Default isn't the org's workspace, and stays the person's: it keeps the server it synced with before, as signing in has always bound it to the first server, so an unclaimed project's threads sync as they did, under that server's policy.
- **Removing workspaces stays as it is.** Someone who doesn't want Default makes the org's workspace the default and removes Default (`silt workspace default`, then `silt workspace remove`).
- **The server sets part of the workspace,** read-only on the member's side, and updated with each fetch:
  - its name and server;
  - its match rules, which are the server's claims (below);
  - the policy.
- **Admins preselect its defaults:** the agent, model, preset and design system new threads start with. Members can change them on their machine, within the policy: defaults only preselect, and the policy is what refuses.
- **The member adds the rest:** stricter rules of their own, `env` such as a separate `CLAUDE_CONFIG_DIR`, and more folders or projects.
- **Signing out keeps the workspace and its last policy in force,** so signing out never loosens the rules. The member can't remove it while the org holds it.
- **Leaving the org frees it,** whether the member leaves or an admin removes them.
  - **A member leaves** with `silt server leave <url>`, or **Leave** on the workspace in Settings › Workspaces. Leaving takes effect on the machine at once, online or not. The machine keeps the leave and sends it when it next reaches the server, before anything else. The server then ends the membership, revokes the person's devices and browser sessions there, and shows admins who left and when the machine says they did. What the machine hadn't pushed by the time it left stays on it.
  - **An admin removes a member** from Settings › Server › Members. The machine learns of it at its next fetch.
  - **Either way,** the workspace stays, with its threads on the machine, but becomes the person's own: the server's parts, rules and claims are lifted, and they can change or remove it. What the server holds of their threads stays there, as any member's does.

### Which projects a server covers
- **The server claims remote patterns,** in the patterns workspaces use: `github.com/acme/*`, `gitlab.acme.dev/**`.
- **A claimed project is in the org's workspace, and only there.** The claims are that workspace's match rules on every member's machine, and assigning a claimed project to another workspace is refused. So the org's policy covers it, whatever folder the clone is in.
  - The workspace's other projects and its chats are under the policy too, as in any workspace bound to a server.
  - Claims come with the policy, at sign-in and with each fetch. A clone claimed after it was put in another workspace moves to the org's workspace at that fetch.
- **A claimed project stays with its server.** Its threads go to the claiming server, or stay on the machine, never to another server.
- **Overlapping claims of two servers:** the project is in the workspace of the server signed in to first, and both servers' policies apply to it: the stricter wins, rule by rule, as a workspace's and an org's do today. Its threads go to the workspace's server only. One server's claims can't overlap each other.
- **Projects outside the claims:**
  - An admin setting, *Take projects outside the claims*, off by default, decides whether the server takes their threads.
  - Chats are threads of no project: they sync when the server takes whole threads.

### The policy
- **Today's `Policy`, set by admins.** It combines with the member's own rules as an org's does now: the stricter wins, rule by rule. A machine keeps the last policy it fetched for as long as it can't reach the server, and starts no agent in covered projects before its first fetch.
- **Two caps on presets:**
  - `max_preset`: an agent outside any sandbox;
  - `max_preset_sandboxed`: an agent in Silt's sandbox. When unset, it's `max_preset`.

  An agent's own sandbox (Claude Code's, Codex's) earns only `max_preset`. Silt can ask for it, but can't check what it allows. Silt's sandbox runs under the same policy's network, folder and device rules (ADR 0093).

  Example: Ask before commands outside, Full access inside.
### What reaches the server
- **By default, only policy.** A member's machine signs in, fetches the policy, claims and sync level, and says which version of the policy it runs. It registers no threads, pushes no deltas or blobs, and reports no agents.
- **Admins turn on more,** in Settings › Server › Sync:
  - **Whole threads.** Their deltas and blobs: files, transcript, artifacts, merge requests and comments. This brings handoff, forks, merge requests, comments, search, notifications and read-only links.
  - **Published artifacts,** without whole threads. A person publishes one artifact's version on purpose. The server keeps that version and its assets, for everyone on the server, or through a read-only link where links are allowed.
  - **Last seen times,** for admins: when each member's machine last reached the server. The server keeps that time anyway, to lapse unused device tokens (ADR 0013); this only decides whether admins see it.
  - **Agent status,** without whole threads. The control channel's reports (ADR 0026), and the phones' Web Push that follows from them (ADR 0028). Reports carry permission requests' titles and questions' text, so this is content too.
- **Threads sync whole or not at all.** A thread's files, transcript, artifacts, merge requests and comments are one log. A server holding only some kinds of delta would keep a copy nobody could resume or fork from. Merge requests need whole threads.
- **The level is a ceiling.** Members may keep any project or thread on their machine (`silt project home local`), and the server never requires sync.
- **The server enforces the level.** It refuses whatever is above it:
  - registering threads and pushing deltas and blobs, unless whole threads are on;
  - publishing artifacts, unless that or whole threads is on;
  - agent reports, unless agent status is on;
  - threads of projects outside the claims, unless the server takes them;

  The daemon checks the same before sending, so it never tries. The agents' rules are enforced on members' machines alone, as now: a machine running a modified `silt` is outside them. The sync level is the one part the server holds on its own.
- **Lowering the level purges what's above it.**
  1. The web UI lists what goes: threads, published artifacts and agent reports, with counts and names.
  2. Once the admin confirms, the server stops taking it, and moves it to the trash.
  3. It's purged after the trash period, 30 days by default, as deleted threads are (ADR 0013).

  Machines keep their own copies, and restoring the level before the purge brings the trash back.

## Consequences
- **The wire format changes:**
  - claims and the sync level in the policy fetch;
  - the admin API;
  - refusals for what the level doesn't allow.

  `PROTOCOL` bumps. The changelog entry says to update every machine and the server together.
- **Code that goes:** orgs' tables and handlers in `silt-server`, `silt org` and `silt project move` in `silt-cli`, workspaces' `ServerBinding::org`, and the org level of the web UI's switcher. `Rules` takes a list of servers' policies, the bound one and any other that claims the project, in place of one org's.
- **Workspaces get a part a server manages.** `workspaces.json` records which workspace each server made, and which of its fields the server sets, so the web UI shows them read-only and `silt workspace` refuses to change them.
- **A hosted Silt serving several companies runs one server per company,** each with its own data directory and config.
- **A company's server sees nothing by default.** Handoff between a member's machines, phones and the hosted app need sync turned on. A person who wants them for work the company keeps private uses their own server for unclaimed projects, which the company's claims keep its repositories away from.
- **Docs:** self-hosting.md's orgs section, sharing.md, servers.md and workspaces.md are rewritten, and `docs/reference/cli.md` is regenerated.
- **UI first:** the admin screens are mocked up before they're built, each in its empty, loading, error and full states, in light and dark.
- **Sensitive projects come later,** in a record of their own: projects a server or a member marks, held to a second policy such as local models only (#620).
- **Teams can come back** if orgs need to narrow visibility within one server once threads sync; nothing here depends on them.

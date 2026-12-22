# 0237: A server can be paused, keeping its sign-in

- Status: accepted
- Date: 2026-12-22
- Builds on: [ADR 0032](0032-several-servers-and-local-projects.md), [ADR 0065](0065-workspaces.md), [ADR 0172](0172-a-server-is-one-org.md)

## Context

A machine signed in to several servers (ADR 0032) keeps trying each of them. When one is down for a while, or runs an older Silt than the machine, every sync round, listing, inbox read and org fetch fails: the daemon's log fills with the same warnings, and the app shows one sync error for whichever server failed last, so the person can't tell which one is at fault.

The only way to stop it was `silt auth logout`. That loses the sign-in, which may take an admin to give back, and it leaves the server's org workspace (ADR 0172) bound to a server the machine is no longer signed in to, after which every save of the workspaces is refused.

## Decision

**A sign-in can be paused.** `servers.json` keeps `paused_ms` on it, set by Settings › Devices and sync or `silt auth pause`, and cleared by resuming or signing in again.

- **Nothing reaches a paused server.** The daemon holds paused sign-ins apart from the servers it talks to (`Core::paused` beside `Core::remotes`), so every loop and lookup that goes through `remotes` passes it by: sync, listings, the inbox, the org, project settings, design systems, themes, commands and presence. Code that forgets about pausing finds no server rather than reaching it. `silt org` and the other commands that use the default sign-in directly refuse while it's paused.
- **It's still signed in to.** A workspace may stay bound to it, and a project's home may be set to it. A request naming it says it's paused and how to resume it, rather than that the machine isn't signed in.
- **Threads wait; they never move.** A thread homed at a paused server records on this machine as before, and syncs when the server is resumed, as the daemon starts every family's sync over then. The default server stays the first one signed in to, paused or not, so a new project's threads wait for it rather than going to the next server.
- **An org's rules keep applying.** Its policy is kept in the store as last fetched, and pausing doesn't drop it: pausing can't be used to step around an org's rules. Leaving the org still works while it's paused.
- **Each server says its own state.** The status lists paused sign-ins with when they were paused and how many threads sync with them, and each server's own sync error, which the settings show on its row. A paused server's last error isn't shown, and the sidebar counts paused servers apart from failing ones.

## Consequences

- Pausing is per machine: another machine signed in to the same server goes on syncing with it.
- Requests already in flight to a server when it's paused, such as a long poll for listings, end by themselves; nothing new starts.
- A server's org rules may go stale while it's paused, as they're fetched again only once it's resumed.

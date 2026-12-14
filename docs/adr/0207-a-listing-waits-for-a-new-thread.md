# 0207: A listing waits for a new thread

- Status: accepted
- Date: 2026-12-13
- Amends: [ADR 0009](0009-sync-and-handoff.md) (how a machine hears of a thread made on another)
- Builds on: [ADR 0180](0180-budgets-for-more-than-one-machine.md)

## Context
A machine hears of a thread it doesn't have only from the server's listing, which a daemon asks for every 3 s (`LISTING_INTERVAL`). Its pulls each wait on a family it already holds (ADR 0009), so none hears of a new one. A thread started on one machine so reached the thread list of another, running and caught up, a median of 4.0 s later (1.7–4.3 s, `multi.new_thread`), while a line in a thread both held took 15 ms (#804).

## Decision
**A listing can wait for the server's threads to change.**
- The server keeps a version of its threads, which moves whenever a listing's threads could differ: a thread registered for the first time, trashed, restored or purged, a project's or a thread's visibility changed, a chat moved into a project, the org's sync level changed.
- Every listing comes with that version in a header (`silt-listed`). A listing asked with `?after=` a version waits until the version passes it, or `?wait=` seconds pass (at most 30), then answers as any listing does.
- **A wait answers only for what its caller may see.** The server keeps the last 1,024 changes, each naming its thread and that thread's owner, or none for what changes everyone's listing (a project's visibility, the org's sync level). A waiting listing is woken by every change, but answers only for one whose thread its person owns or may see, and its header then names that change's version. It answers when its wait runs out with the version it was asked from. A person so learns nothing of when someone else's private thread changes, nor how often. A wait the log no longer reaches is answered at once.
- A daemon that has heard a version from a server keeps one such wait under way for it (20 s). When it's answered with a newer version, the daemon lists that server at once, through the same path as its listing every 3 s, and waits again. That listing every 3 s is unchanged: it still brings what the version doesn't follow, such as running agents and devices.
- The wait's own answer only says that something changed. The listing taken after it is what the daemon takes in, as it compares the trash with what was done here since that listing was asked for.

**Neither side needs the other to have this.** A server that keeps no version ignores `after` and `wait`, answers at once and sends no header, and a daemon that heard no version never waits: they list every 3 s as before. A daemon from before this never asks `after`. The JSON of a listing is unchanged, so `PROTOCOL` stays as it was.

## Consequences
- A thread started on one machine is listed on another a median of 133–146 ms later (`multi.new_thread`, `ci` scale, two runs), against 4.0 s.
- At rest, a signed-in daemon holds one more request open per server, answered every 20 s: `idle.signed_in` 1.26–1.34 % of a core against 1.19–1.31 % before, within run-to-run noise.
- A change wakes every waiting listing on the server for a look at the log, but only the callers who may see it are answered and list again.
- A plain listing's header is the server's version as it is, which counts every change of its threads, everyone's. That's a count of how much the server's threads changed between two listings, at the 3 s grain listings already have, with nothing of whose or what.
- What the version doesn't follow, such as a lease moving or an agent starting elsewhere, still waits for the listing every 3 s.

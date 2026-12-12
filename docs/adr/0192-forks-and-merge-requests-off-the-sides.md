# 0192: Forks and merge requests off the daemon's sides, and their changes kept by the server

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md) (which side answers a fork and a merge request), [ADR 0026](0026-hosted-mode-and-remote-control.md) (the hosted app asks a device for a merge request's changes)
- Builds on: [ADR 0117](0117-conversations-open-at-their-end.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md)

## Context
Forking the real-shaped store's heaviest thread (104,000 deltas) and merging it back, as the budgets for more than one machine measure it (#669), held one of the daemon's sides at every step (#667): `Fork` 1 to 3.2 s and `MrCreate` 0.7 s on the files' side, `MrApprove` 1.4 s there too, and `MrShow` 0.4 s on the agent's side, which ADR 0169 says never waits. The hosted app's merge request page took 0.9 to 1.5 s, as it asked one of the person's devices for the changes each time (ADR 0026), and showed none when no device was online. The Changes tab's diff base read the family's whole log, which a family loaded from its snapshot otherwise leaves unread (#654).

The daemon's log (ADR 0173) named where the time went:
- **Every version a diff compared replayed the family's whole move log.** `FileTree::at` built the tree from nothing; the heaviest family made and removed about 190,000 files, so each version took 100 to 200 ms, and a merge request's view compared four.
- **What the files' side needed of the log, it read whole:** which files the deltas between two versions changed, where a thread was imported and prompted, how a request was merged.
- **The files' side folded the whole family** to say a request's summary once the agent's side had written it: its copy's fold is cold.
- **A fork's checkout was checked out in the files' side's turn,** about 330 ms for a 10,000-file project, and written again by `materialize`.

## Decision
**A tree's version rewinds from its head.** The operations before the first one the version leaves out are the tree's own, so only those after it are undone and done again. A version near the head, as most are, replays a handful. A version's tree is for reading: it keeps no log of its own.

**The family keeps what it read the log for** (#654), as it applies each delta, and its snapshot holds it (`SNAPSHOT_FORMAT` 8):
- each thread's last import, the end of its first scan and its prompts' marks, which the default diff base, `last-turn` and a turn's point read;
- the commits threads were at, which `last-commit`, `commit:` and a family's genesis read;
- how each merge request was merged: its merge's parents and its approval;
- which file each delta that changed one changed, so comparing two versions looks only at those files;
- a digest of each thread's deltas, a sum of a hash of each id, the same whatever order they came in.

A snapshot in format 7 is read with its log, which finds them, and taken again.

**Opening, merging and forking are carried from side to side** (ADR 0169's carried requests), so each side does a short part and neither waits for the other:
- **Opening a merge request:** the files' side records what's on disk in the fork's checkouts and sums up what it changes; the agent's side writes its delta, which is the thread's actor's, and says its summary from its own warm fold.
- **Merging one:** the files' side records the target's disk and picks the side each binary conflict keeps; the agent's side writes the merge, the contents kept and the approval; the files' side brings the target's checkouts to it and tells its agent.
- **Forking:** the files' side readies the family and records the fork; the task carrying it checks out the fork's checkout on a blocking thread, between the side's turns; the files' side then writes the checkout and has its agent's session restored.

A request wrapped for a server or a run's token is still done whole on one side, the files', as before.

**A merge request's view is found in a turn and read off it.** The agent's side finds the base, both sides' changed files and the conversation in its turn; the texts of git's and of blobs, the conflicts and the rendered diff are read and made on a blocking thread, which then answers.

**The server keeps a merge request's changes.** Whoever computes a view with nothing left out, or opens, merges or declines a request, hands the server (`PUT /v1/mrs/{id}/view`) its diff, conflicts, binary conflicts and each file's hash, with the target's digest and whether the request was open. Only a device whose person owns or is shared the fork or the target may: whoever reads the request reads these as its changes. The server keeps them in memory, 256 MiB at most, the oldest let go of first: they're computed from the deltas, so a restart only loses them until a device hands them over again. The hosted app shows them without asking a device:
- while the request is open, when the server's digest of the target's deltas is the device's, so the changes are of the target as the server holds it;
- once it's merged or declined, when they were computed after, as they stay as they were.

Otherwise it asks a device as before, and shows what was kept when none answers. Seen marks come from the server's own (ADR 0024), by each file's hash. A view leaving out git's or other agents' edits (ADR 0069, ADR 0089) is still asked of a device.

## Consequences
- On the real-shaped store's `ci` scale, a fork of the heaviest thread holds the files' side for a fraction of what it did, and neither side folds or replays the family for a merge request. What's left on a side is named in the daemon's log: a fork's `materialize` and its session's restore, and a request's recording of the disk.
- The hosted merge request page answers from the server while what it shows holds, and shows the last changes a device computed when none is online.
- The Changes tab and a merge request no longer read a family's whole log, so a family loaded from its snapshot stays as small as it loaded.
- Each family's snapshot is taken again once, in format 8. The marks cost a few bytes a delta that changed a file, and a few per prompt and commit.
- A device's digest counts deltas the server doesn't have yet, so a view computed before they're pushed isn't shown until a device computes one again.
- An older server doesn't take the views and the daemon carries on; an older daemon doesn't hand them over, and the hosted app asks a device as before. The sync protocol is unchanged.

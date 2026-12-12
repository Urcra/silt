# 0175: Budgets on a store shaped like real use

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0034](0034-performance-budgets.md) (a fixture generated from a profile of a real store)
- Amended by: [ADR 0180](0180-budgets-for-more-than-one-machine.md) (the store moving between machines, and on a server)
- Builds on: [ADR 0037](0037-cloud-machine-budgets.md), [ADR 0126](0126-budgets-for-a-github-actions-runner.md), [ADR 0145](0145-budgets-for-large-working-trees.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md)
- Amended by: [ADR 0182](0182-a-ceiling-on-the-daemons-memory.md) (`real.memory.peak`; the generator in a process of its own; a start whose daemon is killed)

## Context
The budgets' fixtures (ADR 0034) are built for one thing each: a 100 MB transcript, a 50,000-file repository, a family of ten forks. None looks like a store used for months. The slow start (#631), the slow thread pages (#644) and the slow family loads (#645) were found by hand, on one person's Windows machine, in an 8.4 GB store: 1,168 threads, a family of 417,000 deltas with a 104 MB snapshot, families of gigabytes of tool results, 45 checkouts, a folder of 191,000 files. Finding them meant copying that store to another machine (ADR 0173).

A real store can't be a fixture: it holds people's prompts, code, paths and names, and it's gigabytes. What made it slow is its shape, not what it says.

## Decision
**Shapes, not data.** `silt-bench profile <data dir> [--out <file>]` reads a store read-only and writes its shape as JSON, every leaf a number:
- **Counts:** projects, clones, threads (deleted, of no project, chats, memory), families (forked, by agent), forks, merges, merge requests, artifacts, checkouts (managed), sessions, imports.
- **The store's size:** the database and its WAL, delta chunks and rows, snapshots, digests, files' states, small blobs, `blobs/`, search rows.
- **Families as distributions** (min, p50, p90, p99, max, sum, and a histogram in powers of two): deltas, bytes stored, snapshot size and how much of the log it covers, threads, files edited. And the mix of the families' deltas by what they do: each kind of session line (prompt, the agent's text, tool call, tool result, the rest), tool calls, turn marks, directories and files made, text edits with the bytes inserted and the characters deleted, contents set, moves, removes, geneses, commits, forks, merges, merge requests, comments, page writes, leases.
- **Lines' and edits' sizes** as distributions, by kind of line, and edits per file and bytes per edit, of the families other than the heaviest, which have their own sums.
- **Projects:** threads, checkouts, files in the clone (as checkouts or the folder index recorded them) and files' sizes.
- **The heaviest families exactly:** the top five by deltas, by bytes stored and by snapshot size, each with its own mix, since the worst cases are decided by them.

It decodes every delta, on up to 16 threads with a read-only connection each: the 8.4 GB store took 5 to 18 s on the development machine. `decoded` says how much was decoded, should a store ever need sampling. A test holds a profile to numbers only, and to nothing a generated store says (ids, paths, project names, words).

**Profiles are committed** in `crates/silt-bench/profiles/`. The first, `heavy-desktop.json`, is the Windows store above.

**A store is generated from a profile**, the same every time, and cached under the fixtures dir by the profile's hash, the scale and the generator's version:
- each project a git clone of as many files as the profile says, its origin naming the project; chats in folders of their own;
- the heaviest families as they are, and the rest drawn along the distribution of deltas, with the profile's mix; forks where the profile has them, with merge requests and pulls;
- each family a session's turns: prompts, tool calls with their edits and results, the agent's answers and bookkeeping lines, as Claude Code writes them, at the sizes the profile draws (the heaviest at their own means), with the turn marks hooks record; the files the agent makes, edits, moves and removes, and its clone's files it removes or rewrites, as a build's output is;
- a tool result over 8 KiB as 4 KiB of text and an image's base64, as screenshots are: the real store's search holds a fortieth of its tool results' bytes, and base64 compresses no better than images do;
- written straight through `silt_store` and `silt_log`, as recorded families are stored, with snapshots taken as the daemon takes them, where the profile has them;
- the heaviest family, and as many others in each of the other projects as the profile has, with a checkout of its own: a clone holding the family's files, and a session recorded in it; the others imported;
- then started once, unmeasured, and stopped, so it's as a daemon leaves it: digests and the search index written, each checkout scanned at its session's last `Stop`.

What it doesn't reproduce: lines are all Claude Code's, though some families are Silt's own ACP records; checkouts aren't shared by threads, and only those of threads in projects are made, a third of the profile's; clones' files are kept small (ADR 0145's fixtures hold what large files cost); memory threads, artifacts, comments and leases aren't written.

**Two scales.**
- `ci`, the default and the gate's: half the families, projects and chats, a quarter of each family's deltas, the heaviest families' too (417,000 to 104,000), lines cut at 16 KiB, clones of at most 10,000 files of at most 4 KiB. About 257,000 deltas in 450 MB, and clones and checkouts of 130 MB; on the development machine it's generated and warmed in about 18 s, and the three starts take about 25 s.
- `full`: the profile as it is, but clones' files at most 8 KiB, for runs by hand. Generated from `heavy-desktop.json`: 1.25 million deltas in a 7.5 GB data dir (the profile's is 8.4 GB: 4.7 GB of chunks against 5.1, 1.6 GB of rows against 1.6, 141 MB of snapshots against 143, the heaviest family's 419,000 deltas against 417,000), and clones and checkouts of 3.1 GB. It's generated and warmed in about 3.5 minutes, and the three starts take about 4.

**The scenario, `RealShape`,** starts a real daemon on a copy of the store three times, and asks what the UI asks, through the web API with the token `silt open --no-browser` prints (the daemon's `OpenWeb`). The median of the three starts stands:

| Budget | What's measured |
|---|---|
| `real.start.agent` | spawning the daemon to its thread list (`/api/threads`) |
| `real.start.files` | the same, to a small thread's `diff/stats`, asked alongside: the files' side's first answer |
| `real.open.small`, `.typical`, `.heaviest` | a thread's first page of messages (`history?tail=50`), the first time it's opened after the start: a small one (p10 of deltas), a typical one (p50), and the family with the most deltas |
| `real.open.small.warm`, `.typical.warm`, `.heaviest.warm` | that page again |
| `real.open.longest` | the first page of the family with the most bytes stored |
| `real.changes.small`, `.typical`, `.heaviest` | the Changes tab: `diff/stats`, then the first file's diff, the first time |
| `real.threads`, `real.projects`, `real.search`, `real.inbox` | the lists, and a search for a word in most threads, once the threads were opened |
| `real.memory`, `real.memory.heaviest` | the daemon's resident memory once both sides answered, and once the heaviest thread and its changes were opened |
| `real.idle` | its CPU with nothing more to do, over 10 s, on the last start |

Threads are opened first, while their families are unread: a search reads every family.

**They're reported until measured on each machine** (ADR 0145): pending, `check` measures and prints them and never fails on them. Their dev limits are set from three runs on the development machine at the `ci` scale, with about twice the worst of them. Those whose time #644 and #647 took away (`real.start.files`, `real.open.heaviest`, and the memory) are set from runs with both, at about three times what they measured, so that losing either fails them: on the same store, `real.start.files` was 1.53 s without #644 and 152 ms with it, `real.open.heaviest` 341 ms without #647 and 77 ms with it, and `real.memory` 691 MiB against 84 MiB; the cloud's and CI's are scaled from them as `checkout.rescan`'s are (ADR 0037, ADR 0126). Memory isn't throughput, so it has one limit everywhere. A budget turns enforced as ADR 0145 says.

**When one is over, the daemon says why.** The run keeps each start's lines of `logs/daemon.jsonl` that say where the time went (its loads, its first turns, slow turns with their parts and the families they waited for, warnings, ADR 0173), and prints them with the budgets over their limits.

**Adding a profile.** Anyone can run `silt-bench profile` on their own store, look the JSON over, and open a pull request with it; `--profile <file>` measures against it. A profile shows a shape the committed ones don't when its heaviest families, its counts or its mix differ.

## Baseline
At the `ci` scale, on the development machine (32 cores, ext4), three runs at `main` as of this record, each the median of its three starts, and the limits set from them:

| Budget | Three runs | Dev | Cloud | CI |
|---|---|---|---|---|
| `real.start.agent` | 138, 134, 127 ms | < 300 ms | < 1.3 s | < 800 ms |
| `real.start.files` | 1.56, 1.53, 1.53 s | < 3 s | < 13 s | < 8 s |
| `real.open.small` | 5.7, 5.2, 5.2 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.open.small.warm` | 1.3, 1.2, 1.2 ms | < 20 ms | < 85 ms | < 52 ms |
| `real.open.typical` | 4.8, 4.9, 4.6 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.open.typical.warm` | 1.3, 1.5, 1.3 ms | < 20 ms | < 85 ms | < 52 ms |
| `real.open.heaviest` | 331, 341, 341 ms | < 750 ms | < 3.2 s | < 2 s |
| `real.open.heaviest.warm` | 1.2, 1.2, 1.2 ms | < 20 ms | < 85 ms | < 52 ms |
| `real.open.longest` | 77, 66, 63 ms | < 200 ms | < 850 ms | < 520 ms |
| `real.changes.small` | 2.4, 2.4, 2.4 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.changes.typical` | 2.0, 1.9, 1.7 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.changes.heaviest` | 389, 567, 577 ms | < 1.2 s | < 5 s | < 3.1 s |
| `real.threads` | 4.7, 7.9, 8.2 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.projects` | 2.0, 2.0, 1.6 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.search` | 1.35, 1.34, 1.34 s | < 3 s | < 13 s | < 8 s |
| `real.inbox` | 0.6, 1.1, 1.2 ms | < 50 ms | < 210 ms | < 130 ms |
| `real.memory` | 694, 691, 681 MiB | ≤ 1.5 GiB | ≤ 1.5 GiB | ≤ 1.5 GiB |
| `real.memory.heaviest` | 1.02, 1.04, 1.04 GiB | ≤ 2 GiB | ≤ 2 GiB | ≤ 2 GiB |
| `real.idle` | 0.29, 0.28, 0.27 % of a core | ≤ 0.6 % | ≤ 1.2 % | ≤ 1.2 % |

A limit under 50 ms is held at 50 ms (20 ms for a page read again), as a page's request to the daemon varies by a few milliseconds and nobody sees those. `real.idle` is measured after the search, so it holds whatever the daemon still does once every family was read (a WAL checkpoint of a second was logged in that window).

What they say already: the files' side's first answer waits for it to load 477 of the 595 families (1.5 s), and a search reads every family (1.3 s).

At the `full` scale, one run, which the limits aren't set for:

| Budget | Measured |
|---|---|
| `real.start.agent` | 255 ms |
| `real.start.files` | 13.7 s |
| `real.open.small`, `.typical`, `.heaviest`, `.longest` | 6.5 ms, 6.6 ms, 1.59 s, 4.29 s |
| `real.open.small.warm`, `.typical.warm`, `.heaviest.warm` | 1.2 ms, 1.5 ms, 1.2 ms |
| `real.changes.small`, `.typical`, `.heaviest` | 10.5 s, 12.5 s, 20.6 s |
| `real.threads`, `real.projects`, `real.inbox` | 24.7 ms, 4.5 ms, 0.8 ms |
| `real.search` | 18.1 s |
| `real.memory`, `real.memory.heaviest` | 11.1 GiB, 7.3 GiB |
| `real.idle` | 0.07 % of a core |

The daemon's log says where it went: the files' side's first turn took 14 s catching up with the store, loading 945 families, and the Changes tabs waited behind it; the daemon held 11 GiB once both sides answered.

## Consequences
- A start, a thread switch or a load that gets slower on a store like a real one shows in every gate's output, with the daemon's log lines that say where the time went.
- The gate's perf part generates the `ci` store on each run, as a runner keeps no fixtures: about 45 s on the development machine. It wasn't measured on a runner yet; going by ADR 0126's runs, expect two or three times that.
- The budgets measure the store as generated; a profile from a store with another shape (many forks, managed checkouts, other agents) may make a case these don't.
- When the generator changes, its version changes with it, so no stale store is measured.

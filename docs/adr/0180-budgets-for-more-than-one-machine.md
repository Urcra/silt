# 0180: Budgets for more than one machine, and the server

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md) (the real-shaped store also measured moving between machines and on a server)
- Builds on: [ADR 0034](0034-performance-budgets.md), [ADR 0037](0037-cloud-machine-budgets.md), [ADR 0126](0126-budgets-for-a-github-actions-runner.md), [ADR 0136](0136-every-connected-machines-threads-in-one-list.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md)

## Context
Silt's point is moving work between machines: continuing on another one, forking someone's thread, merging it back, and the hosted app (ADR 0006). The budgets measure that only as `sync.push` and `sync.pull`, one 100 MB family between two empty machines, and `app.threads` and `app.history` on a server holding only that family. The real-shaped store (ADR 0175) is measured on one daemon. Nothing measures a machine taking over a thread from a store of 600 families, a machine's first sync of such a store, a server holding it for several people, or a live turn reaching another machine.

## Decision
**Two scenarios on the real-shaped store,** at the scale `--scale` picks (`ci` by default), each with a server on a free port and every machine a data dir of its own, as `silt-cli`'s multi-machine tests have.

**`Handoff`: the store moving between machines.**
- Machine A is a copy of the store, signed in to the server, its daemon started: it pushes the whole store.
- Machine B is brand new: signed in, with clones of the threads' projects and nothing else. From its start: listing A's threads. Then, for a small, a typical and the heaviest thread (`real.open.*`'s picks), from the moment it's asked for: the first page as long as A's, and `silt resume` until its agent starts (an agent that exits at once), alongside each other, one thread after the other, while its first sync goes on. Then until it holds every delta, and its memory then.
- A live line: A's agent writes a line to the transcript of a small thread A records and ends its turn (`Stop`); timed until B's first page of that thread shows it, ten times.
- Machine C catches up, unmeasured. A records a turn of 40 lines on each of the three threads and stops; B, which resumed them, stops; C resumes each: up to date.
- A day: C stops, A writes a day's work into its store (2,000 lines on each of the three threads, 200 on each of 20 others) and starts: its push is timed. C starts and resumes each at once: a day behind. Then until C holds the day.
- Switching the window to C, running: what the sidebar asks for (`/api/status`, `/api/threads`, `/api/projects`, `/api/inbox`) and the heaviest thread's first page at once, until the last answers. And A's CPU while All machines asks it for its threads every 3 s (ADR 0136).
- C forks the heaviest thread, changes a file in the fork and opens a merge request; until A lists it; A's merge request page (`/api/mrs/<id>`, its diff) and the hosted app's; C approves it.

A day's work is written into the store as recorded lines are, the way the generator writes (ADR 0175): most a paragraph, every tenth a tool's result of 8 KiB. A stopped machine's store is written, so what's timed is the machines catching up.

**`Hosted`: the server holding the store.**
- A pushes it; two teammates get accounts. The server restarts: until it listens, and its memory.
- The hosted app's answers, as a browser signed in to it gets them, the first time each: the thread list, the three threads' first pages, search, inbox, merge requests and projects for the owner, then each teammate's thread list; the server's memory once the three have read.
- Four brand-new machines signed in at once, until each holds the whole store: the time, the server's CPU over it, and its most memory. Then a live line from A until all four show it, five times.

| Budget | What's measured |
|---|---|
| `multi.push.first` | A's first push of the whole store |
| `multi.new.listed`, `.synced`, `.memory` | a brand-new machine: listing every thread, holding every delta, its memory |
| `multi.new.show.small`, `.typical`, `.heaviest` | it showing a thread whole, from asking |
| `multi.new.resume.small`, `.typical`, `.heaviest` | it resuming a thread, from asking |
| `multi.live` | a line on A shown on B, median of 10 |
| `multi.resume.current.*` | resuming on a machine up to date |
| `multi.push.day`, `multi.catchup` | a day's work pushed, and caught up with |
| `multi.resume.behind.*` | resuming on a machine a day behind, as soon as it answers |
| `multi.switch`, `multi.poll` | switching the window to another machine; a daemon polled by All machines |
| `multi.fork`, `.mr.reach`, `.mr.view`, `.mr.merge`, `app.real.mr` | forking the heaviest thread and merging it back |
| `server.start.real`, `.memory.real`, `.memory.read` | the server restarted holding the store; its memory, and once three people read |
| `app.real.threads`, `.open.*`, `.search`, `.inbox`, `.mrs`, `.projects`, `.threads.other` | the hosted app |
| `server.fanout`, `.fanout.cpu`, `.fanout.memory`, `.live.fanout` | four machines pulling the store at once; a live line reaching all four |

**Their limits are targets, not baselines.** ADR 0175's limits are set from runs on the development machine; these weren't run there yet. Their dev limits say what feeling instant asks for: what a person asks for and waits on in a tenth of a second (switching, a list, a page), a thread whole in half a second and the heaviest in two, a resume in a second and the heaviest in three, a whole store across in a few seconds a hundred megabytes, as ADR 0034's import. The cloud's are 4.3 times them and CI's 2.6 times, ADR 0175's ratios; memory has one limit everywhere.

**They're reported** (pending) until measured on the development machine, then as ADR 0175's: limits set from three runs there, and enforced once measured on a runner and a cloud session's machine.

## Baseline
Two runs in a cloud session (4 cores, ext4), at the `ci` scale (595 families, 257,000 deltas, a 516 MB server):

| Budget | Two runs | Dev target |
|---|---|---|
| `multi.push.first` | 19.2, 21.3 s | < 5 s |
| `multi.new.listed` | 744, 693 ms | < 3 s |
| `multi.new.show.small`, `.typical`, `.heaviest` | 2.69/2.90 s, 114/80 ms, 41/220 ms | < 500 ms, 500 ms, 2 s |
| `multi.new.resume.small`, `.typical`, `.heaviest` | 9.10/8.80 s, 1.38/1.11 s, 4.94/4.74 s | < 1 s, 1 s, 3 s |
| `multi.new.synced` | 16.7, 16.6 s | < 10 s |
| `multi.new.memory` | 1.98, 1.94 GiB | ≤ 1.5 GiB |
| `multi.live` | 286, 218 ms | < 500 ms |
| `multi.resume.current.small`, `.typical`, `.heaviest` | 528 ms/1.30 s, 574 ms/1.00 s, 3.36/3.07 s | < 500 ms, 500 ms, 1 s |
| `multi.push.day` | 1.44, 1.49 s | < 2 s |
| `multi.resume.behind.small`, `.typical`, `.heaviest` | 2.06/1.64 s, 282/406 ms, 632/604 ms | < 1 s, 1 s, 2 s |
| `multi.catchup` | 3.02, 2.69 s | < 3 s |
| `multi.switch` | 26.9, 29.2 ms | < 100 ms |
| `multi.poll` | 2.44, 2.49 % of a core | ≤ 1 % |
| `multi.fork` | 964 ms, 1.02 s | < 1 s |
| `multi.mr.reach`, `.mr.view`, `.mr.merge` | 773/726 ms, 424/414 ms, 1.43/1.40 s | < 1 s, 200 ms, 1 s |
| `app.real.mr` | 996, 877 ms | < 300 ms |
| `server.start.real` | 8.13, 7.33 s | < 2 s |
| `server.memory.real`, `.memory.read` | 926/924 MiB, 1.72/1.67 GiB | ≤ 1.5 GiB, 2 GiB |
| `app.real.threads`, `.threads.other` | 407/464 ms, 72/75 ms | < 100 ms |
| `app.real.open.small`, `.typical`, `.heaviest` | 12/13 ms, 12/11 ms, 10/10 ms | < 100 ms, 100 ms, 200 ms |
| `app.real.search` | 843, 762 ms | < 500 ms |
| `app.real.inbox`, `.mrs`, `.projects` | 2/4 ms, 42/32 ms, 41/44 ms | < 50 ms, 100 ms, 50 ms |
| `server.fanout`, `.fanout.cpu`, `.fanout.memory` | 20.4/19.3 s, 58/61 % of a core, 2.20/2.20 GiB | < 15 s, ≤ 150 %, ≤ 2 GiB |
| `server.live.fanout` | 300, 291 ms | < 500 ms |

The cloud machine is several times slower than the development one (ADR 0037), so not every number over its target here is over it there. The logs (ADR 0173) and the server's code say where the time goes, and each place over its target has an issue under M18:
- **The server reads every delta at its start**, rebuilds every family's room and the whole search index, and keeps every family decoded in memory ([#662](https://github.com/Urcra/silt/issues/662)).
- **The hosted app copies each family's log for each viewer** before it answers a thread list or a search, keeping up to four copies of each family ([#663](https://github.com/Urcra/silt/issues/663)).
- **A first push loads every family on both of A's sides**: a turn of the agent's side waited 2.4 s on 595 loads, one of the files' side's took 14.6 s ([#664](https://github.com/Urcra/silt/issues/664)).
- **A brand-new machine's first resume takes in what its first sync pulled so far**: the small thread's resume took in 116,000 deltas of other families in one turn of 7.4 s on the files' side ([#665](https://github.com/Urcra/silt/issues/665)).
- **Resuming the heaviest thread the first time on a machine** takes about 3 s on the files' side, its checkout made; the second time 0.6 s ([#666](https://github.com/Urcra/silt/issues/666)).
- **A merge request on a large family** holds a side for each step: `MrShow` 0.4 s on the agent's side, `MrApprove` 1.4 s, a fork 1 s and `MrCreate` 0.8 s on the files' side; the hosted app's view asks a machine for it ([#667](https://github.com/Urcra/silt/issues/667)).
- **A daemon's thread list costs about 70 ms of CPU** each time All machines asks for it ([#668](https://github.com/Urcra/silt/issues/668)).

What's close to its target already: a live line (0.2–0.3 s, from A's turn's end through the server's long poll), a machine listing a whole store's threads (0.7 s), switching machines (27 ms), and the hosted app's pages of a thread (10–13 ms).

## Consequences
- Every gate reports how handing off, forking and the server do on a store like a real one. Both scenarios take about 1.5 to 2 minutes in a cloud session, after the store is generated.
- What isn't measured: a machine over SSH (ADR 0108), which adds its tunnel to `multi.switch`; the git mirror and the forge bridge, which aren't on a path a person waits on (a resume reads the mirror only for a commit its origin lacks, and the bridge works after a push is answered); several people's stores at once, as the generated store's ids are the same each time it's generated.
- `--keep` leaves each machine's data dir and log, and the server's, for a run looked into by hand.

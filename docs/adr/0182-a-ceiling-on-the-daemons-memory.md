# 0182: A ceiling on the daemon's memory

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md) (`real.memory.peak`; the generator in a process of its own; a start whose daemon is killed)
- Builds on: [ADR 0034](0034-performance-budgets.md), [ADR 0037](0037-cloud-machine-budgets.md), [ADR 0116](0116-memory-that-follows-the-work.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md)

## Context
ADR 0175's `full` scale, `heavy-desktop.json` as it is (1.25 M deltas, a 7.5 GB data dir), ran a Claude Code cloud container out of memory: 16 GiB, no swap, 4 cores, and a 13.35 GiB limit on what the session's commands hold together, page cache included. Every session that tried it met it (#649, #650, #657). Some people will have a store like that on a machine with 8 GB, shared with a browser, an editor and their agent CLI. A daemon that can't serve it there is a bug of its own, not the bench's, and its memory has to be bounded by what's being viewed, not by the store's size.

`real.memory` and `real.memory.heaviest` read the daemon's resident memory at two moments. Neither saw the peaks: they come and go inside a request.

Measured in that container, sampling every process each second (#661):

| Process | `main` | `main` + #652 + #655 |
|---|---|---|
| the generator (`silt-bench`, building the store) | 5.3 GiB, and 2.1 GiB kept through every start after | the same |
| the warm-up daemon | 6.65 GiB, loading the family with the most bytes stored for its digest | the same |
| a measured daemon | 10.7 GiB and killed, searching | 11.7, 12.6 and 13.0 GiB, searching; it completes only with nothing else resident |
| the harness, once the store is built | under 300 MiB | the same |

Where the daemon's goes (heaptrack, `main` + #652 + #655):
- opening the thread whose family holds 2.26 GB of tool results: 6.3 GB, for a 305 KB first page. The read holds the family's every stored chunk (2.08 GiB) and every decoded delta (3.15 GiB) at once (#676);
- the heaviest thread's Changes tab: 3.6 GiB of heap, every changed file's texts and the git blobs kept as base texts (#657 counts file by file), and its log for the diff base (#654);
- a search: two families read whole at once, 8.86 GiB of heap (#648, #676);
- between them, freed memory stays resident: 7.26 GB with 1.15 GiB in use 20 s after the search (#677). So each peak starts from the last.

## Decision
**`real.memory.peak`** is the most resident memory the daemon held at any point of a start: from spawning it, through the start, the threads, the Changes tabs, the lists and search, to the idle window. It's the kernel's high-water mark (`VmHWM`), read before the daemon is stopped, and also looked at every 100 ms, so that a daemon the kernel kills still leaves what it held. The median of the three starts stands, as for the other `real.*` budgets.

**Its limit is 1 GiB, at every scale and on every machine,** set for an 8 GB machine. Memory isn't throughput (ADR 0175), and the point is a bound that holds whatever the store's size: the `ci` and `full` stores differ by five times in deltas, and a daemon whose peak grows with the store fails such a machine sooner or later. Of 8 GB, the system and desktop take about 2.5, a browser with a few tabs 1.5 to 2, an editor 1 to 1.5 and an agent CLI 0.5 to 1. That leaves 1 to 1.5 GB for Silt, its browser tab included, which takes 150 to 250 MiB on a thread (below). At `ci` scale, today's daemon is at the limit (1011 MiB) and #652 + #655 bring it under (831 MiB). It's pending as the other `real.*` budgets are, and turns enforced once #676 and #677 bring `full` within it.

**`--daemon-memory <size>`** holds each measured daemon (not the generator or the warm-up) to a size, page cache included, in a cgroup of its own under the bench's. It's Linux only, and works with cgroup v1, or v2 where the bench's cgroup can have children. `--daemon-memory 3G` stands in for what an 8 GB machine leaves the daemon and its page cache, so a run says which step a daemon that size can't get through: the kill reads `killed for going over its limit of 3.0 GiB`.

**The browser tab** is measured once by hand here, not by a budget: the browser bench is another session's.

**The bench fits 16 GiB on its own:**
- The store is built by `silt-bench generate`, a hidden subcommand the scenario runs as a process of its own, so what writing it took is handed back before a daemon starts on it; the allocator kept 2.1 GiB of it otherwise.
- The generator lets go of each family's decoded log once a batch of it is stored (`Family::note_logged`, then `release_log`), and stores a batch at 64 MiB of text as well as at 5,000 deltas. It never reads a log back. Its peak went from 5.3 to 1.0 GiB, and it writes the same store (1,164 families, 1,245,713 deltas), in 176 s rather than 161.
- A start whose daemon exits unasked doesn't end the run. It says which step it was in and what the daemon held, and what it measured before stands; the next start goes on. A `full` run on today's `main` completes, reporting three kills while searching at 12.5 to 12.6 GiB, rather than failing with "connection closed".

**No scale between `ci` and `full`.** Every peak above comes from the heaviest families, which a smaller scale would have to keep as they are to show anything; cutting them hides exactly what runs out of memory, and keeping them leaves the peaks where they are. `full` takes about 15 minutes and 20 GB of disk the first time (an 11 GB store, and a 7.6 GB copy of its data dir for each start in turn), and 5 to 9 minutes after; docs/contributing.md says how to run it in a cloud session.

## Measured
**Under `--daemon-memory 3G`**, at `full`, `main` and `main` + #652 + #655 alike: every start's daemon is killed opening the longest thread (#676), after the start and the small, typical and heaviest threads. Their standalone peaks say the later steps would be killed too: the heaviest thread's Changes tab 3.9 GB, a search 7.8 GB. Under the limit, `real.start.files` went from 0.6 to 2.3 s on `main`, as the page cache is squeezed.

**The browser tab** (Playwright's Chromium at 1440×900, the tab's renderer RSS once each page settled, `main` + #652 + #655):

| Page | JS heap | DOM nodes | Tab |
|---|---|---|---|
| the thread list | 5 MiB | 702 | 146 MiB |
| a typical thread | 10 MiB | 2,152 | 167 MiB |
| the heaviest thread | 33 MiB | 9,208 | 240 MiB |
| the heaviest thread's Changes view (191,592 files) | 945 MiB | 2.3 M | 4.3 to 5.4 GB, then the page crashed |

The Changes view renders every file (#694). Opening the heaviest thread in the UI also asked for its `diff/stats` 13 times in 30 s while the first was counted, which took the daemon to 7.4 GB, against 3.9 GB for the bench's one ask (#657 makes them share one count).

**Unlimited:**
In the cloud container above, `report --scale full` and `--scale ci`, the median of three starts each, with the `full` store generated by this record's generator:

| | `ci`, `main` | `ci`, `main` + #652 + #655 | `full`, `main` | `full`, `main` + #652 + #655 |
|---|---|---|---|---|
| `real.memory` | 77 MiB | 77 MiB | 177 MiB | 182 MiB |
| `real.memory.heaviest` | 602 MiB | 546 MiB | 3.59 GiB | 6.09 GiB |
| `real.memory.peak` | 1011 MiB | 831 MiB | ≥ 12.6 GiB, killed searching | 12.2 GiB |

## Consequences
- A change that raises the daemon's peak anywhere in the scenario shows in every gate's output, not only one that's still resident at the two moments `real.memory` and `real.memory.heaviest` look.
- `full` runs in a Claude Code cloud session, also under `--daemon-memory 3G`, so the issues it finds can be checked where they're worked on, on the machine they're about. Until #676, #677 and #648's search land, the daemon is killed searching on `main`, or comes within a few hundred MiB of it with #652, and the run says so.
- The scenario's own memory is the harness's, under 300 MiB, plus the page cache of the copies; the generator's is given back before any daemon starts.
- `Family::note_logged` is new in `silt-log`. `snapshot()` calls it, so a snapshot holds what it held before; it lets a writer that never reads its log back let go of it before a snapshot.

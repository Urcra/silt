# 0191: Search places hits from the index and digests

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0176](0176-a-search-holds-no-side.md) (what a search reads of the families its hits are in), [ADR 0116](0116-memory-that-follows-the-work.md) (what a family's digest holds)
- Builds on: [ADR 0117](0117-conversations-open-at-their-end.md) (a family's summaries folded as its log grows), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md)

## Context
ADR 0176 took a search off the agent's side, but a search still read every family its hits were in from the store, whole, to time each hit and place it in its turn (#653). At the `full` scale of `heavy-desktop.json` that took 7 s on a 4-core machine. It was also the daemon's largest memory peak, 11.7 to 13 GiB (#676, #687): two families at a time, each held as compressed chunks and decoded deltas at once, the largest with 2.26 GB stored.

A hit needs three things its family's log has:
- **When its delta was recorded**, which the search index didn't keep.
- **Its turn:** how many of its thread's turns were marked before it, and whether a prompt's line came just before its turn's mark (ACP agents mark a turn after its prompt, hooks before).
- **Whether its agent compacted its context after it.**

Each thread's summary already parses every line of its own conversation as its family's log grows (`ThreadFold`, ADR 0117), and keeps what it read in the family's digest.

## Decision
**A search row keeps its delta's time and its kind** beside its thread (`search_threads.time_ms`, `search_threads.kind`), written with the row. A row written before has neither: its hit is timed from its delta alone, read by id, and ranked by the index's own row as before.

The kind ranks the rows: what was said (the prompt, the answer) comes before the tools' input and output. Read from the index's own row, it sits after the row's text, so ranking a word in most rows read every matching row's text, tool results and screenshots' base64 included. On the `full` store, for a word in 142,000 of 220,000 rows, that query took 3.1 s from a cold page cache and 0.43 s warm. With the kind read beside the thread, it took 0.33 s and 0.12 s, with the same 50 rows in the same order.

**A thread's placing is folded with its summary** (`Placing` in `ThreadFold`): each turn's mark (its lamport and time, when the line or mark before it was, and that line's lamport if one came right before), its compactions, and when it first recorded anything. It's folded from the thread's own deltas in log order, the entries its summary already parses, so it costs no parsing of its own. A thread's own deltas follow one another, so their lamports order them as its history does. A hit is placed by its delta's lamport. A server's hit, whose delta isn't known here, is placed by its time.

**The digest keeps each thread's placing** (`ThreadDigest::placing`). A search places a hit from its family's digest. For a held family whose log grew since its digest, it places it from the fold its thread list keeps anyway. Neither reads the log again.

**A family is read only when its digest predates this.** A digest without placings or docs is read from the store off the core: a window of 512 deltas decoded at a time, each folded per thread and dropped, within 256 MiB of stored bytes that searches read at once (a larger family is read alone). The whole log is read only for a family with page data, as docs' and sheets' text needs it. What's read is written back into the digest, so each such family is read once, not at every search.

Placing differs from the history ADR 0176 read in one way: a compaction in work a pull brought in from upstream no longer marks the thread's hits before it as before a compaction. It was the upstream agent's context, not this thread's.

## Measured
In a Claude Code cloud session (4 cores), on stores generated and warmed by this build:

| | ADR 0176 | This |
|---|---|---|
| `real.search`, `ci` | 322 ms | 27 ms |
| `real.search`, `full` | 7.03 s | 317 ms |
| `real.search.threads`, `full` | 14.3 ms | 17.3 ms |
| a search's peak memory, `full` | 11.7 to 13 GiB (#676, #687) | none: the daemon's high-water mark stayed at the 655 MB it reached at start, and a search took 0.12 s, measured by hand on a copy of the store |

**The real-shaped store is kept for the build that warmed it** (amending ADR 0175, which kept it by profile, scale and generator version). A store warmed by an older `silt` has digests without placings and search rows without times or kinds, which the newer build takes as current: each start then measured the first search after an update, 444 ms at `ci` rather than 27 ms. The cached store's key now includes a hash of the `silt` binary, and a store of the same scale kept for another build is removed when a new one is generated.

## Consequences
- A search reads no family when the digests hold placings: it costs the index's query, the servers', and picking the hits.
- The first search on a store whose digests predate this reads the families its hits are in once, one window at a time; each digest keeps what was read.
- Each digest holds a few numbers per turn and compaction of each of its threads.
- Hits whose index rows predate this read their own deltas to be timed, one at a time; rows written since need none.

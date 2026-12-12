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
**A search row keeps its delta's time and its kind** beside its thread (`search_threads.time_ms`, `search_threads.kind`), written with the row. A row written before has neither: its hit goes untimed, and is ranked by the index's own row as before, until the background below writes both.

The kind ranks the rows: what was said (the prompt, the answer) comes before the tools' input and output. Read from the index's own row, it sits after the row's text, so ranking a word in most rows read every matching row's text, tool results and screenshots' base64 included. On the `full` store, for a word in 142,000 of 220,000 rows, that query took 3.1 s from a cold page cache and 0.43 s warm. With the kind read beside the thread, it took 0.33 s and 0.12 s, with the same 50 rows in the same order.

**A thread's placing is folded with its summary** (`Placing` in `ThreadFold`): each turn's mark (its lamport and time, when the line or mark before it was, and that line's lamport if one came right before), its compactions, and when it first recorded anything. It's folded from the thread's own deltas in log order, the entries its summary already parses, so it costs no parsing of its own. A thread's own deltas follow one another, so their lamports order them as its history does. A hit is placed by its delta's lamport. A server's hit, whose delta isn't known here, is placed by its time.

**The digest keeps each thread's placing** (`ThreadDigest::placing`). A search places a hit from its family's digest. For a held family whose log grew since its digest, it places it from the fold its thread list keeps anyway. Neither reads the log again.

**A search never reads a family.** A hit in a family that neither its digest nor a held family's fold places, as after an update, goes unplaced, and that family's docs go unsearched, until it's placed.

**Families whose digests predate this are placed in the background.** The agent's side lists them as it reads its digests at start, and places them one family at a time, off the core: a page of a thousand deltas at a time (a stored chunk's worth, so a page holds at most two chunks, not the family's), each folded per thread and dropped. The whole log is read only for a family with page data, as docs' and sheets' text needs it. Each family's placings and docs are kept in its digest as it's read, and its older search rows get their times and kinds. Requests are answered meanwhile, and searches answer from what's placed so far. A first search after updating once read those families itself, the hits' two at a time: 28.7 s and a 4.19 GiB peak at `full` (#689).

Placing differs from the history ADR 0176 read in one way: a compaction in work a pull brought in from upstream no longer marks the thread's hits before it as before a compaction. It was the upstream agent's context, not this thread's.

## Measured
In a Claude Code cloud session (4 cores), on stores generated and warmed by this build:

| | ADR 0176 | This |
|---|---|---|
| `real.search`, `ci` | 322 ms | 27 ms |
| `real.search`, `full` | 7.03 s | 317 ms |
| `real.search.threads`, `full` | 14.3 ms | 17.3 ms |
| a search's peak memory, `full` | 11.7 to 13 GiB (#676, #687) | none: the daemon's high-water mark stayed at the 655 MB it reached at start, and a search took 0.12 s, measured by hand on a copy of the store |
| `real.search.upgraded`, `full`: the first search after updating | 28.7 s (#689) | 835 ms |
| `real.memory.upgraded`, `full`: the highest memory until every older family was placed | 4.19 GiB (#689) | 1.15 GiB |
| `real.search.upgraded`, `real.memory.upgraded`, `ci` | 444 ms | 130 ms, 251 MiB |

**The real-shaped store is kept for the build that warmed it** (amending ADR 0175, which kept it by profile, scale and generator version). A store warmed by an older `silt` has digests without placings and search rows without times or kinds, which the newer build takes as current: each start then measured the first search after an update, 444 ms at `ci` rather than 27 ms. The cached store's key now includes a hash of the `silt` binary, and a store of the same scale kept for another build is removed when a new one is generated.

## Consequences
- A search reads no family when the digests hold placings: it costs the index's query, the servers', and picking the hits.
- On the first start after updating, searches answer at once, with fewer hits placed, timed and docs found until the background has placed every family. `real.search.upgraded` and `real.memory.upgraded` measure that start, on a copy of the store rewritten as an older build left it.
- Each digest holds a few numbers per turn and compaction of each of its threads.
- The background reads every older family once, for as long as reading it takes; its memory is a page's chunks plus what's folded, until #676's streaming reader replaces the page reads.

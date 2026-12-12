# 0181: A long thread's history is kept in the store

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0127](0127-switching-threads-waits-for-nothing-else.md) (where a history read whole comes from), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md) (what the generated store's warm start does)
- Builds on: [ADR 0117](0117-conversations-open-at-their-end.md), [ADR 0177](0177-the-family-budget-weighs-what-families-hold.md)

## Context
A thread's first page is its last 50 entries (ADR 0117), but the daemon reads every line of the thread to answer it. Each entry's number, and the page's `total`, `from` and `version`, which the web UI reads on and scrolls back by, depend on every entry before it, and counting entries means parsing every line. After a restart, the first page of the family with the most bytes stored took 3.28 s at the `full` scale of the real-shaped store (#650): 29,800 deltas holding 2.55 GB of tool results, every one parsed for a page of 50.

The history the daemon reads is small next to what it's read from: entries cut as a page carries them, a tool's output to its last 4 KiB and an image without its data (`cut_for_page`). The longest family's is 1.6 MB compressed at the `ci` scale.

The alternatives were a page that doesn't carry absolute numbers until the rest is read, which changes `HistoryPage` and the web UI's paging, or entries counted without being read, which a transcript's lines don't allow.

## Decision
**A long history read whole is kept in the store.** One of 1,000 entries or more (`STORED_FROM`) read whole off the core, by the loader or on a blocking thread (ADR 0127), is written to `thread_histories` once the page that read it is answered: its entries and turns as JSON, compressed with zstd, by the length of the family's log it was read at. A thread keeps one, replaced by the next.

**The loader reads it back** when a page asks for the history of a family it loads, and the family's log is still the length it was read at. Otherwise it reads the history whole, as before, and keeps it again.

**A history read from the store is read again whole once its log grows.** Reading on from where it was needs the transcripts' reading state (which tool call a result answers, which subagent a transcript is), which isn't kept. So `history_unkept` says it's to be read whole, off the core, and that read is kept in its place.

**A log is only appended to, except when it's replaced or cleared** (an erasure, or the server's history taken in place of this machine's): the store forgets the family's histories then, and a thread's when it's removed.

**The real-shaped store's warm start opens the heaviest families' threads** (ADR 0175), once it has settled, and settles again. A person's longest threads are ones they've opened, so a store a daemon ran on keeps their histories. `real.open.longest` then measures what reopening a long thread after a restart takes. A thread never opened, or one whose log grew since, still reads its history whole the first time.

## Consequences
At the `ci` scale, on a 4-core cloud machine, four runs: `real.open.longest` from 88 to 94 ms before to 27 to 31 ms. Its history is 7,435 deltas of transcript lines. The `full` scale wasn't run there: it needs more memory than the machine has. There, the 3.28 s were parsing 2.55 GB, and the history kept is cut, so expect the page to take about as long as reading back the kept history.
- The store holds a second copy of each long thread's history, cut: 1.6 MB for the longest at the `ci` scale.
- `real.open.heaviest` didn't change: the heaviest family's 104,000 deltas hold a history of 130 entries, too short to keep, and its first page costs its load.
- A long thread an agent is working in grows its log, so its history is read whole again after each restart, then kept. Keeping the transcripts' reading state would let it read on instead.
- The format is the daemon's (`STORED_FORMAT`): a history in another one is read whole and kept again, so a change to entries needs no migration.

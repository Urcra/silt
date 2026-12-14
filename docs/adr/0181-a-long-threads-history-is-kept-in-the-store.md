# 0181: A long thread's history is kept in the store

- Status: accepted, amended by #688
- Date: 2026-12-12
- Amends: [ADR 0127](0127-switching-threads-waits-for-nothing-else.md) (where a history read whole comes from), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md) (what the generated store's warm start does)
- Builds on: [ADR 0117](0117-conversations-open-at-their-end.md), [ADR 0177](0177-the-family-budget-weighs-what-families-hold.md)

## Context
A thread's first page is its last 50 entries (ADR 0117), but the daemon reads every line of the thread to answer it. Each entry's number, and the page's `total`, `from` and `version`, which the web UI reads on and scrolls back by, depend on every entry before it, and counting entries means parsing every line. After a restart, the first page of the family with the most bytes stored took 3.28 s at the `full` scale of the real-shaped store (#650): 29,800 deltas holding 2.55 GB of tool results, every one parsed for a page of 50.

The history the daemon reads is small next to what it's read from: entries cut as a page carries them, a tool's output to its last 4 KiB and an image without its data (`cut_for_page`). The longest family's is 1.6 MB compressed at the `ci` scale.

The alternatives were a page that doesn't carry absolute numbers until the rest is read, which changes `HistoryPage` and the web UI's paging, or entries counted without being read, which a transcript's lines don't allow.

## Decision
**A long history read whole is kept in the store.** One of 1,000 entries or more (`STORED_FROM`) read whole off the core, by the loader or on a blocking thread (ADR 0127), is written to `thread_histories` once the core has taken it, encoded on a blocking thread: its entries and turns, and what reading on from it needs, as JSON, compressed with zstd, by the length of the family's log it was read at. A thread keeps one, replaced by the next.

**What reading on needs is kept with it** (#688): the transcripts' reading state, which tool call a result answers and which subagent a transcript is. Each agent's transcript reader says what it remembers and takes it up again (`Reader::saved`, `Reader::restore`); Claude Code's and ACP's remember nothing, and the others a few maps of ids. A history whose reader can't say is kept without it, and read whole again once its log grows.

**The loader reads it back** when a page asks for the history of a family it loads. When the family's log grew since, it reads on over only the deltas added: from the family where it holds them without reading its log whole, else from the store, decoding only those. A rewind, a merge or a fork among them changes what came before, so the history is read whole then, and kept again. A family held whose history was let go of reads it back from the store the same way, on the core over what's added, rather than cloning the history's deltas to read it whole on a blocking thread.

**A history read whole is read from the store, a window of the log at a time** (#688). With nothing kept, the loader reads only the deltas a history reads, its threads' conversation and merges, whose positions the projection knows, 1,000 positions of the log at a time; a window holding none of them, as one of file edits alone, isn't read. A thread with no fork nor merges reads its own conversation in log order, in one pass, the next window read and decoded on a blocking thread while this one's lines are read; what a revert rewound is marked once they're all read. Another's order comes from its deltas without their lines first, and they're read again in that order. The family's log is never held decoded whole for it.

**The histories held in memory have a budget**, 64 MiB as their entries are estimated, besides the 16 threads (ADR 0127): the least recently read go first, the one read last however long. One let go of is read back from the store when next asked for.

**A log is only appended to, except when it's replaced or cleared** (an erasure, or the server's history taken in place of this machine's): the store forgets the family's histories then, and a thread's when it's removed.

**The real-shaped store's warm start opens the heaviest families' threads** (ADR 0175), once it has settled, and settles again. A person's longest threads are ones they've opened, so a store a daemon ran on keeps their histories. `real.open.longest` then measures what reopening a long thread after a restart takes. A thread never opened, or one whose log grew since, still reads its history whole the first time.

## Consequences
At the `ci` scale, on a 4-core cloud machine, four runs: `real.open.longest` from 88 to 94 ms before to 27 to 31 ms. Its history is 7,435 deltas of transcript lines. The `full` scale wasn't run there: it needs more memory than the machine has. There, the 3.28 s were parsing 2.55 GB, and the history kept is cut, so expect the page to take about as long as reading back the kept history.
- The store holds a second copy of each long thread's history, cut: 1.6 MB for the longest at the `ci` scale.
- `real.open.heaviest` didn't change: the heaviest family's 104,000 deltas hold a history of 130 entries, too short to keep, and its first page costs its load.
- A long thread an agent is working in grows its log; after a restart its first page reads only what was added since its history was kept (#688).
- The format is the daemon's (`STORED_FORMAT`): a history in another one is read whole and kept again, so a change to entries needs no migration.

### As amended (#688)
On the same machine, at the `ci` scale, alternating with `main` three runs each: `real.open.longest` 30 to 35 ms reopened against 87 to 96 ms, and 76 to 83 ms the first time, read from the store a window at a time; `real.open.heaviest` 116 to 132 ms against 160 to 192 ms, its first page reading its 258 conversation deltas rather than its 104,000; `real.memory.heaviest` 499 MiB against 573 to 613 MiB.

At the `full` scale, with #687's bench merged in to run it in a cloud session, one run: `real.open.longest` 186 ms against the 3.28 s #650 found, and `real.open.heaviest` 629 ms. `real.memory.heaviest` was 4.06 GiB, most of it the heaviest family's log the Changes tab decodes (#654), and the daemon was killed while searching on two of the three starts, as on `main` (ADR 0182).
- A transcript reader that can't say what it remembers, a new agent's until it does, leaves its histories to be read whole again once their logs grow.
- Reading a history the first time reads the store a window at a time, rather than every chunk at once on several threads: a window is read ahead on a blocking thread, which keeps a long thread's first page as quick as before at the `ci` scale.
- The budget lets go of a long history that isn't read; reading it back from the store parses it again, a few milliseconds for the longest at the `ci` scale.

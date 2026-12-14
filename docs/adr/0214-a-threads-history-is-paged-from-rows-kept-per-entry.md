# 0214: A thread's history is paged from rows kept per entry

- Status: proposed
- Date: 2026-12-14
- Amends: [ADR 0127](0127-switching-threads-waits-for-nothing-else.md) (histories held in memory), [ADR 0181](0181-a-long-threads-history-is-kept-in-the-store.md) (a long history kept whole in `thread_histories`), [ADR 0210](0210-a-threads-first-page-is-read-before-its-family-loads.md) (the loader's early read of a history)
- Builds on: [ADR 0018](0018-daemon-optional-capture.md), [ADR 0117](0117-conversations-open-at-their-end.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0176](0176-a-search-holds-no-side.md), [ADR 0183](0183-the-server-holds-the-rooms-in-use.md), [ADR 0212](0212-a-pages-answers-wait-only-for-what-they-read.md)

## Context
A page opens a thread at its end (ADR 0117), but the daemon reads the thread's whole history before it cuts that page. When the family isn't held, the loader decodes the snapshot's rest to learn which deltas are the thread's, runs every one of its conversation deltas through the transcripts' reader, and only then takes the tail (ADR 0210). A family storing 5,000 deltas or more, or 16 MiB, loads in the large lane, one at a time, behind the other large loads. So switching to a thread takes time that grows with the thread, and with its family, though what's shown doesn't.

Measured on a real 3.5 GB store, 183 families, on the 20 families with the most deltas (#875):
- The longest thread has 41,856 entries, 35.8 MB of them cut as a page carries them. The transcripts' reader alone takes 215 ms over them in the `perf` build, before any delta is decompressed or decoded.
- The family with the second-most deltas, 79,163, has a thread of 812 entries. Opening it pays for the family's snapshot and the large lane, not for its history.
- `thread_histories` (ADR 0181) was to spare a second read, but it keeps a history whole as one compressed JSON value, read and decoded whole, so it grows with the thread too. On that store it was empty, though several threads have more than its 1,000 entries and had been opened. Why isn't known yet.

The server already does without this. Its index keeps each thread's history as rows, one per entry (`history_entries`, ADR 0183), noting whether each opens a turn, has news of a task or was rewound, and the history version it was added or rewound at, so a page of the hosted app is a few lookups (#704). Only a fork's history, or that of a thread that pulled, which reach into other threads, reads the family's room.

Appending to a history needs the transcripts' reader as the last entry left it, since a line can read differently after earlier ones (ADR 0181). On the same store, that reader saved (`HistoryReader::saved`) every 200 entries was at most 9.6 KB as JSON and 2.7 KB compressed, and it could always be saved. Claude Code's and ACP's readers remember nothing.

## Decision
**The store keeps each thread's history as rows, one per entry,** shaped like the server's `history_entries`: the thread, the entry's number, the delta it came from and its stored `seq`, whether it opens a turn of the thread's own side, whether it has news of a task, whether it was rewound, the family's log length it was added or rewound at, and the entry cut, as JSON. Each turn is a row too: its number, the entry it opens at and its prompt. Each thread indexed has a row saying:
- how many entries it has, its history version, and the delta its last entry came from;
- the prompt the next turn starts with;
- its transcripts' reader as saved, compressed;
- where its history comes from: its own conversation, or its source's up to a fork point, then its own.

Each family has a row too: the stored `seq` its deltas are indexed through.

**A page is read from the rows,** as the server's `kept_page` reads them:
- the total;
- a tail page back to the start of the turn it begins in, found among the rows that open one;
- from where the history changed since the `known` version;
- the entries with news of a task before the page.

A page's `version` is the family's log length its rows take in, as a page read whole says, so a viewer holding a version from either reads on from the other. A thread's turns are read from its turn rows. Nothing of the family is read: a cut page of a thread with rows, or its turns, is answered off the side's turn through the store's pool, as a search is (ADR 0176), unless its history is already held as its log is now, which answers at once as before. It doesn't wait for a load or a lane.

**The rows are a cache the daemon keeps, caught up from the stored deltas.** Like a snapshot (ADR 0210), they're made from the deltas alone. So capture without a daemon writes nothing more (ADR 0018), and `silt.sqlite` and `blobs/` stay a complete backup. One writer takes each family's deltas stored past its indexed `seq`, in stored order:
- **A conversation line** goes through its thread's reader, taken up from where it was saved. The writer adds the line's entries and saves the reader again.
- **A turn's start** (`PromptSubmitted`) adds a turn row.
- **A revert** (`Rewound { to }`) marks rewound the thread's entries after those of `to`, up to the revert, at the log length after it, as `silt_log::rewound_in` finds them. `to`'s position is the store's, from the row every delta keeps of its id. Earlier rows are only marked, never written again.
- **A merge request merged into the thread** adds its entry.
- **A fork or a pull** (`Fork`, `Merge`) means the thread's history reaches past its own deltas: its rows go, and it's read whole as before (ADR 0181), as the server reads the room for these.
- **A reader that can't say what it remembers** leaves its thread without rows too.

The writer takes in a family's deltas a stored chunk's worth at a time, 1,000, each written in one transaction with its `seq`, so the rows always match some point of the log and a write holds the store's lock briefly. It runs a quarter second after each commit the log hub sees (ADR 0169), on neither side's turn. A page catches its family up first, waiting for a write under way, as the server's readers wait for its writer (ADR 0183). Catching up reads only the deltas past the indexed `seq`: after a capture, a few rows after the last chunk. After a while with no daemon, it reads what was captured meanwhile, once.

**Threads stored before this get their rows in the background,** 3 s after a start, the most recently active family first, from their stored deltas. A page of a thread without rows yet is answered as before.

**A log replaced or cleared drops its family's rows** in the same transaction, and it's taken in again, as `thread_histories` was forgotten then.

**Later, in steps of their own** (#875):
- **A fork reads its source's rows, then its own.** Entries before the fork point would be the source's rows, shown as inherited, the fork starting from a copy of the source's reader as saved then; a source row rewound after the fork would show as not rewound. Only a fork made from its source's last indexed delta, whose reverts don't reach back past its fork point.
- **What reads a whole history reads its rows,** all of them or those of a kind, a scan of a table rather than the transcripts read again: artifacts, the gallery, memory, comments placed on messages, a search within a thread, and an entry asked for whole.
- **Then `thread_histories` (ADR 0181), the histories held in memory (`HISTORIES_KEPT`, `HISTORIES_BUDGET`, ADR 0127) and the loader's early read (ADR 0210) go,** once nothing reads them.

Pages of 200 entries, each with a reader saved at its start, were the other shape considered (#875). Rows per entry are what the server already pages, and they need a saved reader only at the history's end. A row is never read through the reader again, and a fork made from its source's head starts from the reader the source has then.

## Consequences
- Opening a thread indexed reads a few rows and decodes about a page of JSON entries, whatever the thread's length or its family's. It no longer waits for its family to load, or for a large family's load in the large lane. `real.open.heaviest` and `real.open.longest` (ADR 0175) are to show how much that saves.
- The rows take what the entries take cut, as JSON: 35.8 MB for the longest thread on the measured store, about 194 MB for the threads of its 20 largest families. They're in `silt.sqlite`, outside the blobs' budget Settings › Storage keeps.
- Each capture writes a row per entry it adds and saves its thread's reader again, at most a few KB compressed on that store. That's done by the writer, off the sides' turns.
- The daemon and the server keep histories in the same shape, but in two databases, so the queries that page them are written twice. Sharing them is separate work.
- The rows are a second projection of the log in the daemon, as the server's digests are in it. Changing what an entry holds bumps a format kept with the rows, and a format the build doesn't write is indexed again in the background.
- Forks and threads that pulled still read their history whole, as slowly as before, until the steps above.
- Until those steps, the whole read, `thread_histories` and the histories held stay beside the rows, for what still reads them.
- A family whose log is replaced is taken in again. A server restart makes every machine take its families in again (#816), so each restart does that for them all until that's fixed.
- `thread_histories` was empty on the measured store only because its daemon had updated hours before and no long thread had been opened since: the real-shaped store's warm start keeps them as ADR 0181 says.
- The real-shaped store's warm start (ADR 0175) waits for the rows too, as a store a daemon ran on has them.

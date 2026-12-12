# 0184: A recording session's store stays under its transcript

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0035](0035-deltas-stored-once-compressed.md) (when rows go into chunks), [ADR 0011](0011-history-tools-search-and-web-ui.md) (what search indexes of a tool)
- Builds on: [ADR 0034](0034-performance-budgets.md), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md), ADR 0178 (#678)

## Context
Four Claude Code sessions recording at once on the real-shaped store (`busy.growth` and `busy.wal`, ADR 0178, `ci` scale) wrote 36 MiB of transcript, and the data dir grew 2.63 times that. The WAL reached 73 MiB (#672). `dbstat` showed where it went:
- **Rows:** +38 MiB in `deltas`, and +1 MiB in `delta_chunks`. ADR 0035 packs a family's rows into a chunk once a thousand of them wait. A session recording tool output writes a few hundred lines of hundreds of KiB each, so its rows never reach a thousand, and stay uncompressed for as long as it records. The real-shaped store held 92 MiB in rows like these from before, 38 families with over 512 KiB waiting.
- **Search:** +42 MiB in `search_content` and `search_data`. Every text tool result was indexed whole, a second copy of the transcript.

ADR 0175 found the real store's search holding a fortieth of its tool results' bytes, because those were mostly images. Someone whose tool results are text, as most people's are, pays for the transcript three times over.

## Decision
**A chunk closes at a thousand rows, at 512 KiB of them** (`CHUNK_BYTES`), **or at a delta of 64 KiB or more** (`LONG_ROW_BYTES`), whichever comes first. An append counts the bytes of the rows waiting (`length(data)`, which reads a row's header and not its bytes) along with the new deltas. Each chunk that fills is compressed and stored, as before. A long line, a tool's output most often, goes straight into a chunk without first being written as a row: written as a row, then again into a chunk, the long lines were most of the pages a busy machine wrote to its WAL (#706). Readers already took a chunk by its `first_seq` and `last_seq`, so the store's format doesn't change, and builds before this read the new chunks as they are. There is nothing to migrate either: a family's waiting rows over the limit are packed by its next append, and `silt compact` packs those of every family.

512 KiB keeps the uncompressed bytes a live family holds to about what one tool's output can be, while a chunk is still long enough for zstd to find what its lines repeat.

**Search indexes a tool's call or output of up to 16 KiB whole** (`silt_agents::indexed`). Past that, it indexes the distinct lines, and if those are still over 16 KiB, the first 12 KiB and the last 4 KiB. What a person looks for in a tool's output is a file, a test's name, an error or a command's summary. Those are distinct lines, and errors and summaries come at the end. The same cut is used by capture, by search rows written after a pull, and by the server's index, so every machine and the hosted app find the same things. The thread keeps every byte, and a hit still opens the whole output. Rows already indexed stay as they are.

**The WAL is cut back to 16 MiB each time SQLite starts it over** (`journal_size_limit`), instead of keeping the largest size it reached until commits pause. While commits never pause, the WAL is still bounded by `AUTOCHECKPOINT_PAGES`.

Emptying the WAL between commits that never pause was tried: a TRUNCATE checkpoint after 2 s without a pause, waiting up to 250 ms or 50 ms for the writer and readers. It brought the WAL's peak to 49–57 MiB, but not every time (72.8 MiB once), and it held a hook's commit back while it ran: `busy.hook.max` went from 353–585 ms to 558–798 ms. It wasn't kept. The WAL's volume comes from each captured line being its own commit, about 130 a second, each writing every B-tree and FTS page it touches. That is the daemon's batching to fix (#706).

## Measured
In a Claude Code cloud session (4 cores), `ci` scale, three runs each:

| | `main` with ADR 0178's scenario | This |
|---|---|---|
| `busy.growth` | 2.63×, 2.63×, 2.65× | 0.51×, 0.52×, 0.53× |
| `busy.wal` | 72.3, 72.4, 72.1 MiB | 63.7, 72.5, 63.3 MiB |
| `busy.hook` (p95) | 89.4, 89.2, 85.8 ms | 84.7, 86.4, 83.6 ms |
| `busy.hook.max` | 353, 403, 585 ms | 432, 710, 520 ms |

`dbstat` after a run: `deltas` grew by 2 MiB rather than 38, and the search tables by none rather than 42. `busy.hook.max` is the longest of several hundred hooks, and varies by about 200 ms from run to run on `main` as well.

## Consequences
- A session's store grows by about half its transcript while it records, not 2.6 times it.
- A family read while it records decodes more, smaller chunks: one at each long line, and otherwise about 512 KiB of rows.
- A word that only appears in the middle of a long, varied tool output, past its first 12 KiB and before its last 4 KiB, isn't found by search. It's still in the thread.
- Stores from before keep their whole-output search rows, and their waiting rows until each family records again or `silt compact` runs.
- `busy.wal` stays near `AUTOCHECKPOINT_PAGES` while several agents record, and sometimes goes past it, until commits are batched (#706).

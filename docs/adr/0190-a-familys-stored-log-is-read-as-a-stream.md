# 0190: A family's stored log is read as a stream

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0035](0035-deltas-stored-once-compressed.md) (how chunks are read), [ADR 0177](0177-the-family-budget-weighs-what-families-hold.md) (what a log read again holds while read)

## Context
A family's deltas are stored in compressed chunks of 1,000, then rows after the last chunk (ADR 0035). Every read went through `StoredDeltas`. It fetched every chunk of the family into memory, then decoded the positions asked for, on up to eight threads, while still holding every chunk. On the `heavy-desktop.json` store at `full` scale (ADR 0175, ADR 0182), the family with the most bytes stores 2.26 GB, most of it screenshots' base64 in tool results. Reading it held 2.08 GiB of chunks and 3.15 GiB of decoded deltas at once (#676). Every reader paid that, whatever it needed: opening the thread's first page, the warm-up's digest of the family, search (two families at a time, 8.86 GiB), and the blob sweeps.

## Decision
**Reading a family's stored deltas is a stream.** `silt_store::DeltaReader` reads through a connection of its own. It fetches a page at a time: the chunk holding the next delta, else up to 64 of the rows after the last chunk. Each page is fetched in its own read transaction, so rows packed into a chunk meanwhile are found there. A page's deltas are read out of the chunk one at a time through zstd's stream decoder, never decompressed whole first. Pages are fetched as the reader takes them:
- `pages(family, seqs)`: the pages themselves, for a reader of the deltas as stored (the sweeps);
- `deltas(family, seqs)`: decoded deltas, decoding pages ahead on threads while they hold at most 32 MiB stored between them. A family of short deltas still decodes on several threads; one of large tool results decodes a page at a time;
- `read`, `Store::deltas_in` and `Store::visit_deltas`, for a reader that keeps them all, or one that folds them and keeps nothing.

`StoredDeltas` is gone. The loader, a log read again (ADR 0177), a log let go of, the index's batches, the histories read with a load, the sweeps and search all read through the stream.

**Search's reads share a byte budget** (`silt_store::ReadBudget`) instead of a count of two families. Each read reserves what its family stores, and one storing more than the 256 MiB budget is read alone.

## Consequences
Measured on a 4-core, 16 GiB cloud machine, on `main` with #652, #655 and #687 merged, before and after:
- `full` scale, one run each: `real.memory.peak` from 7.91 to 5.62 GiB, `real.memory.heaviest` from 4.11 to 3.91 GiB, `real.search` from 7.96 to 8.55 s, `real.open.heaviest` from 1.08 s to 994 ms.
- `ci` scale, the median of three each: `real.memory.peak` from 665 to 615 MiB and `real.memory` from 84 to 76 MiB. `real.memory.heaviest` (494 and 497 MiB), `real.open.heaviest`, `real.open.longest` and `real.search` stayed within their noise.
- Heaptrack at `full` after the change: the store's reads hold 218 MiB at the peak, the log `diff_base` reads whole (#654). The peak of 4.18 GiB of heap is now a 191,000-file thread's Changes on the files' side (#702).
- A read that keeps nothing holds one compressed chunk and the delta it's on. A read that keeps every delta (the log a family holds, search's whole-log read) still holds them all decoded, and that is now what bounds the peak. Making a held log smaller (tool results left unread) and making search not need the whole log (#653) are separate work.
- A chunk is 1,000 deltas whatever their size, about 70 MB in the family above. Closing a chunk at a byte size too is the write path's (#672). Nothing here assumes 1,000.
- The pool no longer reads deltas. Readers share the reader's one connection a page at a time, and each holds it only while that page is fetched.
- The budget weighs a family by what it stores, which for text is about a seventh of what it decodes to. Those families are small, and the large ones are tool results that barely compress.

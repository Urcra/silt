# 0206: A thread's Changes are counted when its agent's turn ends

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0193](0193-a-diffs-stats-are-paged.md) (a large diff's stats counted off the turn, its first page first), [ADR 0204](0204-a-large-diffs-files-are-viewed-off-the-turn.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0196](0196-a-hook-waits-at-most-half-a-second-for-a-large-change.md)

## Context
After ADR 0204, opening the heaviest thread's Changes in `silt-bench`'s full `RealShape` showed its first page in about 2.4 s cold, and its totals many seconds later. The count reads every changed file's two texts, 1.34 GB for that thread's 191,000 files. Packed, `git cat-file --batch` alone reads them in 8 s, cold or warm: it's the inflating, not the disk. Loose, as the bench's fixture keeps them, it takes 21 to 24 s, the disk's. Batching the reads, more threads and gix's pack cache each gave a few tenths of a second.

So the count can't get much faster. It can happen when no one is waiting. A thread's Changes change when its agent's turn does, and a person opens them after.

The counts were kept in memory by the pair of texts counted, so the same change counted again cost nothing. That was lost at every restart, and was bounded at about 20 MB.

## Decision
- **When an agent's turn ends, the daemon counts the thread's Changes, the whole thread's and its last turn's, as a page first asks for them.** The files' side does it once what the turn changed is recorded: it's queued behind the turn's scans in the checkout's queue (`Work::CountAhead`). It's asked at the end of the agent's side's turn, behind the hook's own wait, so the `Stop` hook never waits on it. Each diff is then a job of the background's, behind every request, so a page opened as the turn ends goes first and counts what it asks for itself. It's counted off the turn as any large diff is (ADR 0193, ADR 0204) and kept as a page would keep it, in memory and on disk (#784). Only the daemon counts ahead: a hook's own process would wait on it.
- **The first page asking while a count ahead goes on gets the first page at once,** counted first, as the page starting a count would. It then asks again and waits for the rest (ADR 0193).
- **What's counted is kept in the store by the pair of texts counted** (`diff_counts`, keyed by a hash of the two sides), the newest million kept, about 60 MB. A count looks up there what it doesn't hold in memory before reading any text. A large count's new counts are written behind its answer. So a diff counted again, after a restart or at the next turn's end, reads only the texts it hasn't counted.
- **A file added or removed whole is counted from its lines, not its rendered diff.** Every line of one side is signed, so the counts and the size follow from the lines alone, split as `similar` splits them.

## Consequences
- On the heaviest thread, cold, after a turn that wrote 3 files: opened 5 s after the turn's end, its Changes showed their totals in 0.69 to 0.81 s, against 3.9 to 4.2 s with the first page at 1.7 to 1.9 s before. The `Stop` hook answered as before, 0.2 to 0.4 s. A first-ever count took as long as before, 17.4 to 19.0 s against 19.0 to 19.2 s.
- A count ahead holds the files' side for the trees and the first page, about a second on the heaviest thread, right after a turn ends. A page opened in that second answers its first page that much later, and a prompt asked within it waits at most half a second for it (ADR 0196).
- Each turn's end recounts its thread's whole diff: it views every file again, as ADR 0204 has it, and reads only the texts the turn changed. On the heaviest thread that's about 3 s off the turn, at a moment nobody waits on.
- A first-ever count reads every text, as before.

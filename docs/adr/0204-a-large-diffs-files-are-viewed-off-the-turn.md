# 0204: A large diff's files are viewed off the turn

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0193](0193-a-diffs-stats-are-paged.md) (a large diff's first page answered while the rest are counted), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0116](0116-memory-that-follows-the-work.md), [ADR 0199](0199-a-read-keeps-nothing-it-decoded.md)

## Context
Opening the Changes of the heaviest thread in `silt-bench`'s full `RealShape` (191,000 files written) held the files' side for 6.7 to 7 s cold before the first page was answered. Nearly all of that was viewing each file at both versions: its state is decoded from the store the first time it's read (ADR 0116), a lookup of its own in `file_states`, 191,000 of them.

A diff's stats need each file's two versions only to count it, and that already happens off the turn (ADR 0193). Which files changed, and in what order, mostly needs only the trees: a file whose path differs between the two versions (written, removed or moved) is a change whatever its content. Only a file whose path stayed needs its content looked at to tell.

## Decision
- **A diff of more than 200 files, with at most 2,000 of them keeping their path, is listed from its trees on the turn.** Those keeping their path are viewed there, to drop the ones whose content didn't change. The first page's files are viewed there too, so the first page is answered as before.
- **The rest are viewed off the turn, on the thread that counts them.** The family hands out their states as stored, by hash, or copied when they changed since (`Family::files_apart`), and that thread reads and decodes them, then counts.
- **States are read many at a time, in the order of their hashes,** the order `file_states` keeps them in (`ReadFile` takes many hashes, `FileStates::read_many`), on the turn and off it alike (`FilesApart::read_with`). Each batch is let go of once its files are viewed, as any read's states are (ADR 0199).
- **A diff with more files keeping their path is viewed on the turn as before,** its states read together. Telling which of them changed takes their content, so listing them can't wait.

## Consequences
- The heaviest thread's first page went from 7.0 s cold to 2.4 to 2.5 s with its repository packed, and from 9.8 to 10.4 s to 2.4 to 2.7 s with its objects loose, as `silt-bench` makes it. The files' side's turn went from 6.1 to 9.1 s to 1.2 to 1.3 s. Its totals came about 1 to 2 s sooner, 10.3 to 11.3 s against 12.3 s packed: the count's reads from git are most of what's left, and loose objects add about 12 s of them.
- A state that can't be read off the turn counts its file as missing there. It isn't noted as unreadable, which replays the family, until something on the turn reads it.
- The off-turn thread holds every listed file's state while it views them, as the turn did.

# 0211: A thread's Changes are patched by what a turn touched

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0206](0206-a-threads-changes-are-counted-when-its-agents-turn-ends.md), [ADR 0204](0204-a-large-diffs-files-are-viewed-off-the-turn.md), [ADR 0193](0193-a-diffs-stats-are-paged.md)

## Context
With ADR 0206, a thread's Changes are counted when its agent's turn ends. Still, opening them right as the turn ends, the most common moment to open them, took about 4 s on the heaviest thread of `silt-bench`'s full `RealShape`: the whole thread's diff was listed and every one of its 191,000 files viewed again, though the turn changed three.

The counts kept for a diff also didn't last. Whenever the agent's side wrote a thread's or a checkout's row, which it does at every turn, the files' side threw away every diff it had counted, and any count under way: the heaviest thread's first count, 20 s, was never kept.

## Decision
- **What's kept of a whole thread's diff says which file each entry is and where the diff starts it,** with the version the diff starts from, in memory and on disk with the stats (#784).
- **When the log has only grown since, by edits, creations, moves and deletions of files, and the diff starts where it did, only the files touched are viewed and counted again.** They're patched into what's kept, in its order. A file touched for the first time since the diff started takes its path then from where it is: unmoved until now, it hadn't moved since. Deltas outside the thread's head are left out. Paths are those of the tree at the thread's head, as its view keeps it.
- **Anything else counts the diff whole, as before:** a directory moved or deleted, git's edits or a fork or merge in the growth, a file moved for the first time since the diff started, more than 5,000 files touched, or stats kept without which files they are.
- **Reading the records again forgets only what's kept of threads that moved to another family or are gone,** and everything only when the clones diffs read texts from changed.

## Consequences
- On the heaviest thread, cold, in runs interleaved with ADR 0206's alone: opened right as a turn that wrote 3 files ended, its Changes showed their totals with their first page, in 0.48 to 0.77 s, against a first page in 1.9 to 2.7 s and totals in 4.2 to 5.1 s. After a turn that wrote 2,000 files: 0.63 to 0.64 s, against 4.3 to 4.4 s. The `Stop` hook answered as before, and a first-ever count took as long, 21.3 to 23.4 s against 21.5 to 24.0 s.
- A patched diff is the diff counted whole: a test patches one through an edit, a removal, a rename, a file written back and a file in a new folder, and compares each with a count from scratch.
- A turn that touches thousands of files patches all of them on the files' side's turn, up to 5,000; more are counted whole off the turn as before.

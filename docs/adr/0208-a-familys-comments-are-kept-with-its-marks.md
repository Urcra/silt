# 0208: A family's comments are kept with its marks

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0116](0116-memory-that-follows-the-work.md) (a family loaded with its log unread), [ADR 0195](0195-a-threads-reads-come-in-one-answer-per-side.md)

## Context
Opening a thread, its page asks the daemon's agent's side for what it shows besides the history in one answer (ADR 0195), and the thread's comments are part of it. A family is loaded from its snapshot with its log left unread, and what a page or a capture needs is kept where reading it doesn't need the log: the marks keep where its threads were prompted, committed and merged (#710). The comments weren't among them: `Family::comments` read the whole log back from the store to pick out the thread's, and kept it decoded after.

On the real-shaped store at `full` (ADR 0175), that was ~210 ms of the heaviest thread's cold open: its family's 419,000 deltas read to find no comment. Every other part of the page's answer and the history page itself waited behind it on the agent's side (#802).

## Decision
**The marks keep the comments' deltas.** Each delta that adds, resolves, answers or sends a comment is kept with the marks as it's applied, in the log's order, and the comments are read from those. They're few and small, being written by people.

**A snapshot keeps them after the marks**, in format 9. One in format 8 still reads: its comments are found in the log, read without keeping it, until the snapshot is taken again, which a loaded family's outdated snapshot is within seconds (ADR 0116).

## Consequences
Measured in #802's pull request.
- A family's first load after an upgrade reads its log once for its comments, and once more when its snapshot is taken again; neither keeps it. That's what every open of a large thread cost before.
- Other reads that need the whole log, such as the family's merge requests, still read it; each is moved to the marks when it's found holding up a page.

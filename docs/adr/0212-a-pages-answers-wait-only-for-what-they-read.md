# 0212: A page's answers wait only for what they read

- Status: accepted
- Date: 2026-12-13
- Builds on: [ADR 0210](0210-a-threads-first-page-is-read-before-its-family-loads.md) (a history read before its family loads), [ADR 0208](0208-a-familys-comments-are-kept-with-its-marks.md) (comments kept with the marks), [ADR 0195](0195-a-threads-reads-come-in-one-answer-per-side.md)

## Context
Opening a long thread whose family isn't held, the page's first screen came in ~180 ms (ADR 0210), but its `opened` answer, what the agent's side says besides the history (ADR 0195), waited for the family's whole load: ~450–600 ms for the heaviest on the real-shaped store at `full` (#843). Any request naming a thread waits for its family to load, and each part of `opened` names one, though most read nothing of the family: whether its agent runs, its queued prompts, how far its files are behind, its pending approvals and its design system come from the core's state, the store or the thread's folder. Of what's left, the comments come from deltas the snapshot keeps (ADR 0208).

## Decision
**A request that reads no family doesn't wait for the one it names.** `Request::reads_no_family` says which: `Live`, `Queue`, `FilesBehind`, `Approvals` and `ThreadDesignSystem`. Any other request naming a thread still waits for its family.

**A thread's comments are answered from its snapshot while its family loads.** The loader reads the comments' deltas from the snapshot's rest with the histories someone waits for, after them, from where reading the history stopped, and the core keeps them while the family loads. A thread whose comments are each on a message or an element, which need nothing of the family to place, has them answered from those, placed by the history read early. One on code, a page or a cell waits for the family, which places it. They're kept only while the load is under way, which everything that changes the family waits for, so none is missed, and let go of once the family is held.

**A snapshot read whole reads its parts into the buffer they're joined in**, rather than each into its own and then copied.

## Consequences
Measured in #843's pull request.
- `opened` comes about when the first screen does; `opened/files` still waits for the files' side's load, for the paths it couldn't write (#846).
- A request added to `reads_no_family` has to read nothing of the family; a test answers each kind with its family unheld.

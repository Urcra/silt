# 0196: A hook waits at most half a second for a large change being recorded

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md) (how long a hook's mark waits for the scans it asked for)
- Builds on: [ADR 0018](0018-daemon-optional-capture.md)

## Context
In ADR 0169, a prompt's mark waits for the scans already asked for for at most 2 s, then goes ahead. Every other hook, such as a tool's end or a turn's end, waits for its scan, however long that takes.

A hook process waits for the daemon for 2 s (`HOOK_TIMEOUT`). Past that it captures in its own process instead (ADR 0018): it loads the family and scans the checkout all over again. Under a large change, such as an agent's `git checkout` of 20,000 files, the files' side is still recording when the tool's end arrives. So every hook ran into the client's 2 s, a prompt's too since its bound was the same 2 s, and then captured all of it again: 7.5 to 9 s a hook in `silt-bench`'s `Churn` scenario (#717).

## Decision
- **A prompt waits at most `HOOK_WAIT`, half a second,** for the scans asked for before it, rather than 2 s. Then its mark is recorded and it's answered, after its session's earlier hooks still waiting, so the session's marks stay in order.
- **Any other hook, such as a tool's or a turn's end, waits at most half a second for a large change still being recorded in its checkout** (as the files' side last said, not counting a new thread's first scan). That includes an answer its mark left waiting on what git did during the tool.
- **With no large change being recorded, it still waits for its scan.** That way the agent's next tool can't change the files before this tool's changes, and git's, are recorded as this tool's. `silt-cli`'s `what_git_rewrote_between_turns_can_be_left_out_of_the_diff` failed under CI's load when every hook went ahead after half a second.
- **What the files' side records later keeps its author.** The author was fixed when the scan was asked for (`Work::Scan`, `Work::Named`). So a tool's changes recorded after its end mark are still the tool's.
- **Half a second, well under the client's 2 s,** leaves room for what the hook does around its wait. A prompt has a budget of 850 ms on a cloud machine.

## Consequences
- In `Churn`, `churn.prompt` went from about 7.5 s to 643 to 687 ms, and `churn.tool` from about 7.5 s to 526 to 636 ms. No hook captured in its own process.
- A turn's boundary is kept when the scans asked for finish within half a second, rather than 2 s. ADR 0169 measured a rescan of a 137k-file folder at about 0.6 s, so in a folder that large the last turn's late changes now show under the new turn more often, in its diff and for a fork or a revert at that turn. The Changes tab already says when the files are behind.
- Under a large change, a tool's change can be recorded after the tool's end mark, and its author still makes it the tool's. Files the agent's next tool changes before the large change is read are taken in with it, as large changes already were.

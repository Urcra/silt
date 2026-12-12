# 0178: Budgets for a busy machine and the CLI

- Status: accepted
- Date: 2026-12-12
- Builds on: [ADR 0034](0034-performance-budgets.md), [ADR 0145](0145-budgets-for-large-working-trees.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md), [ADR 0173](0173-the-daemons-log-says-where-its-time-goes.md), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md)

## Context
The UI should feel instant: switching threads, opening one, opening a very large one. ADR 0175's `real.*` budgets measure that on a store shaped like real use, but with one idle daemon answering one request at a time. A person's machine is rarely idle. Several agents record at once, a branch switch or a build rewrites thousands of files in a watched checkout, the machine was just rebooted, and people run `silt` commands as often as they open the UI. None of that was measured, so nothing said where Silt falls short when a person is actually working.

## Decision
**More scenarios on the same store.** Each starts a real daemon on a copy of ADR 0175's generated store (`heavy-desktop.json`, `ci` scale by default) and drives it as a person and their agents do. The time goes to the pending (reported) budgets below, and the daemon's log and the bench's own lines say where it went.

| Scenario | What it does | Budgets |
|---|---|---|
| `Busy` | Four `silt claude` sessions through `silt-fake-claude`'s new `load` script, each in its own 5,000-file repository: 12 turns of 9 tools, with edits spread over 40 files, every third tool a command answering 256 KiB, and 30 ms between steps. Meanwhile the UI lists threads, opens one it hadn't, and reads a live thread's page and Changes every 100 ms. The same UI rounds first run for 3 s on the quiet daemon, for comparison. | `busy.hook` (p95 of every hook, as the agent times it), `.hook.max`, `.threads`, `.open`, `.live`, `.changes` (p95 of each request), `.agent_event`, `.files_event` (`LongestEvents`), `.settle`, `.wal` (the WAL at its largest), `.memory` (VmHWM), `.retained` (resident once idle again, over before), `.growth` (the data dir's growth over the transcript bytes written), `.idle` |
| `Churn` | A 30,000-file repository with a live session. Between turns, a person's `git checkout` rewrites 20,000 files. Then the agent's next turn rewrites them back in a Bash call. The UI asks throughout, until the daemon has been quiet for 10 s (longer than the watcher waits before it takes a large change in). | `churn.wait` (the UI's longest wait), `.settle`, `.prompt`, `.tool` (the hooks after), `.files_event`, `.memory` |
| `Cold` | The daemon started three times with the page cache dropped: as root through `/proc/sys/vm/drop_caches`, otherwise per file with `posix_fadvise` (`silt_os::forget_cached`). Then `silt open --no-browser`, with no daemon and a cold cache, and with the daemon running, until the UI's page and its thread list are served. | `start.cold.answer`, `.threads`, `.page`, `.files`, `open.cold`, `open.warm` |
| `Cli` | With the daemon running (median of 3): `silt log`, `show`, `history --limit 50` of the heaviest thread, `diff`, `search`. `silt claude` until Claude Code's stand-in is started, with and without a daemon. `silt fork` and `silt resume`, in a clone of the thread's project. `silt import` of the 100 MB transcript. | `cli.*` |
| `Acp` | A thread started from the web UI with `silt-fake-agent` (300 ms a turn), until its answer is on the page, and its next prompt the same way | `acp.start`, `acp.prompt` |
| `Idle` | The daemon left alone for a minute, once the heaviest thread was opened, sampling memory, threads, open files and the WAL every 10 s | `idle.cpu`, `idle.growth` |

`silt-fake-claude --resume` and a first run both take `FAKE_SCRIPT=load`. When it starts and each hook's time go to `FAKE_HOOK_TIMES`, so hooks are timed where Claude Code would wait for them, process start included. The gate builds `silt-fake-agent` with the perf build.

**The dev limits are targets, not measurements.** ADR 0175 set its limits at twice what the store measured, to catch regressions. These scenarios are here to find shortfalls, so their dev limits say what feels instant: a hook within 50 ms, the UI's requests within 100 ms (200 ms for Changes), a side's longest event within 100 ms (250 ms for the files' side), the daemon quiet again within 2–3 s, the store no more than 1.5 times the transcript, as `store.size` holds. Cloud and CI limits are scaled from them as before (×4.25 and ×2.6 for times; memory and ratios are the same everywhere). A budget over its target names the issue that brings it under. The rest are pending until measured, as ADR 0175's are.

**Memory is peak and steady.** The maintainer's constraint is a store like `heavy-desktop` on an 8 GB machine, so `busy.memory` and `churn.memory` are VmHWM, the most the daemon held. `busy.retained` and `idle.growth` say what stays held once the work is done.

## Baseline
One run of each on a Claude Code cloud container (4 cores, 16 GB, ext4), perf build, `ci` scale. Two runs where noted. Cloud limits in brackets.

| Budget | Measured | Target (dev) |
|---|---|---|
| `busy.hook` | 93 ms, 110 ms | 50 ms (210) |
| `busy.hook.max` | 437 ms, 702 ms | 200 ms |
| `busy.threads`, `.open`, `.live` | 24, 48, 17 ms | 100 ms |
| `busy.changes` | p95 52–161 ms, max 1.4 s | 200 ms |
| `busy.agent_event`, `.files_event` | 237–256 ms, 410–467 ms | 100, 250 ms |
| `busy.wal` | 73 MiB | 64 MiB |
| `busy.memory`, `.retained` | 1.03–1.08 GiB, 250 MiB | 1.5 GiB, 256 MiB |
| `busy.growth` | 2.63× | 1.5× |
| `busy.idle` | 0.00 % | 0.6 % |
| `churn.wait` | **172 s** (a small thread's Changes) | 100 ms |
| `churn.files_event` | **185 s** (325 s in an earlier run) | 250 ms |
| `churn.tool`, `.prompt` | 12 s, 2–12 s | 500, 200 ms |
| `churn.memory` | 1.28 GiB | 1.5 GiB |
| `start.cold.answer`, `.threads`, `.page`, `.files` | 47, 183, 192, 233 ms | 200, 1,000, 1,500, 3,000 ms |
| `open.cold`, `open.warm` | 173 ms, 20 ms | 1 s, 200 ms |
| `cli.log`, `.show`, `.history`, `.diff` | 18, 9, 37, 7 ms | 200–300 ms |
| `cli.search` | 680 ms | 1 s |
| `cli.log.nodaemon`, `cli.claude`, `cli.claude.nodaemon` | 122, 46, 69–153 ms | 1 s, 300 ms, 1 s |
| `cli.fork`, `cli.resume` | 2.56 s, 605 ms | 1 s, 2 s |
| `cli.import` | 1.9 s, all of it one `Import` event on the agent's side | 2 s |
| `acp.start`, `acp.prompt` | 451, 367 ms, the agent's 300 ms included | 500, 400 ms |
| `idle.cpu`, `idle.growth` | 0.08 % of a core, +0.1 MiB (542 MiB resident) | 0.2 %, 8 MiB |

What they say, each with its issue:
- **A large change in a watched checkout** (#670). The files' side spends 90 % of its time in `CausalGraph::minimize` under `Family::apply → advance_head`, once per file, so a change of n files costs O(n²). The agent's side's catch-up turns grow to 12–39 s, and the UI's Changes waited 172 s.
- **Several agents** (#671). Every catch-up of the files' side rebuilds each checkout's paths (`Bridge::reconcile`): 72 % of its time. Hooks are 4–5 times their idle cost.
- **The store's growth** (#672). Rows stay uncompressed while a session records, and search holds every text tool result whole.
- **Memory recording leaves held** (#673). 250 MiB more once four sessions end.
- **An import holds the agent's side** (#674). 1.9 s for 100 MB.
- **A `Job` is anonymous in the log** (#675), so finding which one held a side took `perf`.
- Forking holds the files' side 2.5 s, and resuming the heaviest thread 0.6 s. #667 and #666 cover these from the many-machines side.
- The cold start, `silt open`, the everyday commands, the ACP path and idle are within their targets at this scale. Memory at idle is 0.5 GiB at `ci` scale; #661 owns how that scales.

## Consequences
- Each shortfall can be taken as its own task, with a budget that reports it in every gate's output and turns enforced once its issue lands.
- The gate's perf part grows by these scenarios: about 40 s for `Busy`, 15 s for `Cli`, `Cold` and `Acp` together, and 70 s for `Idle`. `Churn` takes 4 minutes on a cloud container until #670 is fixed (its timeout is 20 minutes), and seconds after that.
- `Cold` drops the whole page cache when it runs as root, which slows whatever else the machine runs for a moment. Elsewhere it drops only the data dir's and `silt`'s pages. On macOS and Windows it can't drop anything, and says so.
- Not covered: the desktop app's start (Tauri, which the gate builds only with WebKitGTK; the browser session's bench owns the UI's side of it), a local model's own time (only Silt's share of an ACP agent's is measured here), search across compaction (#652 and #653 are on search), and stores of other shapes.

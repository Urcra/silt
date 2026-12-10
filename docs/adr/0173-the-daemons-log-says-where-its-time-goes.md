# 0173: The daemon's log says where its time goes

- Status: accepted
- Date: 2026-12-10
- Builds on: [ADR 0116](0116-memory-that-follows-the-work.md), [ADR 0169](0169-the-agents-side-never-waits-on-the-files-side.md)

## Context
After the daemon was split in two (ADR 0169), Silt on Windows showed loading skeletons for minutes after it started, and stayed slow. The daemon's log didn't say why:
- it logged a turn only once the turn ended and took 250 ms or more, with its event's name alone. For the first 8.5 minutes the agent's side was in its load, which is no turn, so the log had no line at all;
- a slow turn didn't say which part of it was slow. Every slow `Tick` read the same, though the tick itself took 8 ms and telling the files' side took the rest;
- nothing said a family was loaded only to be let go of again, as each turn did 13 of them;
- one run didn't start a line of its own, and nothing said whether the one before had stopped or been killed;
- `daemon.log` was text, never rotated (9 MB on that machine since October), and on Unix it was the daemon's stderr too.

Finding the cause meant copying the 8.4 GB store to another machine, profiling a daemon run on it, and adding timings by hand. A problem seen once, on someone else's machine, should be found from the log they send.

## Decision
**The daemon's log is for a program to read as well as a person: a JSON object a line, with what's needed to find where the time went.**

### The file
- `$SILT_HOME/logs/daemon.jsonl`, written by the daemon itself on every OS, rotated at 16 MiB with the last four kept: 80 MiB at most, and no rotated file older than 30 days, so a quiet machine's log doesn't reach back years. What it writes outside its log in the background, as an abort's last words, goes to `logs/daemon.stderr.log`, moved aside past 1 MiB as the next daemon starts, one kept. An older build's `daemon.log` is removed at the first start.
- Each line holds `ts` (UTC, to the millisecond), `level`, `target`, `os_thread`, `pid` and `msg`, then the event's fields, with numbers as numbers. What a side of the daemon logs says which, as `side`; `thread` is left to the many lines that name a Silt thread.
- `silt daemon logs` shows the last run as text, `--runs <n>` more of them, `--json` the lines as stored, and `--path` the files. A daemon run in a terminal prints the same as text.
- **A report is one file to attach.** `silt daemon logs --report` writes `silt-report-<when>.zip`: the last three runs as stored and as text, the end of the stderr log, and the build, the OS and the store's size. The home directory, the data dir and the user name are replaced by `~`, `<data>` and `<user>`, in text and inside JSON strings, where Windows doubles a path's backslashes. Other paths, as a project's outside the home directory, stay: the person looks it over before sharing it. The report reads only files (`silt_daemon::log_files`), so it's made while the daemon is stuck or stopped. Settings gets a section that downloads the same zip, served without a turn of either side.
- `silt server run` logs text on stderr, or the same JSON with `SILT_LOG_FORMAT=json`.
- What it never holds: requests' and events' contents, prompts, transcripts, files' contents, query strings (the event bus's carries the token). It holds paths, ids, timings and errors.

### What it says
- **A run's bounds.** `daemon starting` with the build, the OS, the store's size, and whether the daemon before stopped: a file, `logs/daemon.running`, is there while one runs. `daemon stopped` at the end.
- **The start, step by step.** Each side's `loaded`, with the time each step of its load took and the families it waited for meanwhile; `first turn taken; requests are answered`, with the time since the process started; the stale digests every request waits for, as they start and end.
- **Each turn by its parts.** A turn is timed in steps: the lock, catching up with the store, hooks left for later, the event, the files' work, telling the other side, and ending the turn. One of 250 ms or more is logged with every step's time, the families it waited for to load and for how long, and the events queued behind it. Something new that can hold a side up gets a step of its own.
- **A side stuck in one turn, while it's stuck.** A watchdog thread looks at each side every second. One still in a turn or its load after 10 s is logged with its step and the family the loader is on, then at 30 s, a minute, 2 and 5 minutes, and every 5 minutes after. A turn that never ends, or a daemon killed in one, still leaves its line.
- **Each side's health.** Every minute the watchdog weighs each side: its turns and their share of the minute, its slowest, the most events queued, the families loaded (waited for or ahead) and let go of, and what those held take against the budget. That's logged every minute a side was busy (5% of it in turns, a slow turn, or a family waited for) and every 15 minutes otherwise, with the process's resident memory and CPU. 20 families loaded and as many let go of in a minute adds a warning of its own.
- **What a slow turn worked on.** Its handling notes sizes where they matter (the files a diff covered, the paths a change named, the deltas taken in), and the slow turn's line carries them.
- **A request still unanswered.** Every request a page or a command sends is held as open until it's answered. The watchdog logs one still open at 10 s, 30 s and so on, by route or command: a request that never gets its answer, as a handler waiting on a reply that never comes, is seen while it waits. A hook's answer that took 1 s is logged, and past 10 s warned of, as an agent CLI gives up on a hook after a while.
- **Answers by route.** Each minute, every route's count, p50, p95 and max, the slowest first, logged when one was slow (a p95 of 300 ms, or one answer of 1 s) and every 15 minutes otherwise. A page's request of 500 ms is a line of its own, of 2 s a warning; by route, never path or query.
- **What a side keeps track of.** The health line counts the minute's watcher events, rescans, pushes, pulls and their failures, and says how many files are still to record, how many roots are watched, polled or rescanned whole, and how many deltas no server has yet.
- **The page itself.** The web UI tells the daemon how long a thread or the Changes tab took to show, the errors it didn't catch and its event socket coming back, through `POST /api/client-log`: at most 120 events a minute, messages cut short. A view's time counts into the answers by route.
- **Agents.** Each probe of an installed agent, an ACP run's start, initialize, session and exit with the end of its stderr when it failed, how long a permission request waited, the gateway's slow or failed upstream requests, by host only, and `llama-server` starting and stopping.
- **Silt's other processes,** in files of their own beside the daemon's and in the same form: hooks recording on their own (`hooks.jsonl`), written only when a hook was slow, unanswered or unrecorded; and the desktop app (`desktop.jsonl`): its start, `silt open`, switching machines, SSH tunnels and WSL. The writer is a crate of its own, `silt-logging`, which the desktop app's workspace takes too.
- **A panic,** with its thread and a backtrace.
- **Settings › Logs** shows the latest run (when it started, how long until it answered, the slowest step of its start, its warnings and the busiest side) and downloads the report, all read from the files without a turn of either side.

### How it's built
- Each side has a `Pulse`: what it's doing now, timed by step, and its counts for the minute. The family loader counts what it loads, and whether its side waited, into its side's pulse. These are atomics and a few short-held locks, taken a few times a turn.
- The watchdog runs on its own thread, so it reports a side that's stuck however its loop is.
- The JSON is written by a `tracing` layer of Silt's own, in `silt-logging`, so its fields and their order are Silt's to keep. Timing is plain code, not `tracing` spans: a span's time is known only once it closes, and the watchdog needs what a side is in while it's in it.
- Requests in flight and answers by route are counted process-wide, as `tracing`'s dispatcher is: every way in (the web API, the control channel) counts into the same place, and the watchdog reads it.

## Consequences
- A log sent with "Silt started slowly" or "it hangs" names the step or the part of a turn that took the time, the families behind it, and how busy each side was. On the store that hung, its first lines name `tell_other_side` taking 42 s of a 42 s load, every slow `Tick` taking its time in `tell`, and a side loading and letting go of 143 families a minute.
- An idle daemon writes a few lines an hour; a busy one about two a minute, and a line for each slow turn. The rotation bounds the rest.
- Tests and scripts read `logs/daemon.jsonl`. An older build's `daemon.log` is left where it is.
- The server's turns aren't timed this way yet, and the desktop app's log can only be built where WebKitGTK is.

# 0179: The browser on a store shaped like real use

- Status: accepted
- Date: 2026-12-12
- Builds on: [ADR 0034](0034-performance-budgets.md), [ADR 0101](0101-the-ui-under-heavy-load.md), [ADR 0127](0127-switching-threads-waits-for-nothing-else.md), [ADR 0175](0175-budgets-on-a-store-shaped-like-real-use.md)

## Context
The real-shaped store (ADR 0175) times the daemon's answers: a thread's first page in 5 ms, the heaviest's in a third of a second. Nobody looks at those. A person looks at a page, and the browser was measured only on one synthetic 2,000-message thread (`web.thread`, `web.scroll`, `web.change`), alone in its store. Whether the UI feels instant with 600 threads in the sidebar, a thread of 100,000 deltas, and an agent streaming into a long thread wasn't known, nor whether the time went to the daemon or to the page.

## Decision
**A Playwright scenario, `web/e2e/real.spec.ts`, measures the UI on the real-shaped store,** on the perf build, as its own project (`real`), after `perf`.

**`silt-bench real-store <dir>`** gives it the store: it generates the store from the profile at the scale asked (`ci` by default) if it isn't cached, copies its data dir to `<dir>`, and prints what it holds, the threads `RealShape` opens (small, typical, heaviest, longest) and every family's first thread, as JSON. `web/e2e/real-fixture.sh` starts a daemon on it, and records beside it a 2,000-message session of its own with `silt track`, for a live turn to stream into, and a session in a folder of 191,000 small files, the profile's largest, which the `ci` scale's clones don't reach.

**What it measures,** from the input to the first useful paint and to settled (the last change to the page before a second of quiet), in the page's own clock:

| Budget | Parts |
|---|---|
| `web.real.load` | first load of All threads to its rows listed, to settled, long tasks, DOM nodes |
| `web.real.list` | 60 wheel notches down All threads and the sidebar; filtering typed key by key; unfolding every project |
| `web.real.switch` | a sidebar click to the thread's first rows: five cold, six warm, eleven back and forth 80 ms apart, and a small thread clicked 30 ms after the heaviest (ADR 0127) |
| `web.real.open` | the heaviest and the longest threads: drawn, settled, long tasks, 100 notches up, JS heap, the tab's memory, DOM nodes, scrolling to the start and back to the end |
| `web.real.changes` | the heaviest thread's Changes tab: listed, settled |
| `web.real.folder` | a thread in a folder of 191,000 files with no commits, and a turn that wrote a build's 10,000 more: from a click to its Changes tab counting the 201,000, the tab's first rows, five pages of "More files", the large-scan notice, the DOM; how many times the stats were asked for while the first answer was counted; then the expanded review (`/t/<id>/review`): settled, the tab's memory, DOM nodes. A tab past 2 GB is closed and reported, as a runner has 7 GB |
| `web.real.search` | a word typed key by key in the palette, to its hits; the Search page, Enter to results |
| `web.real.live` | a tool call and its result every 250 ms, each told by its hook: from a hook answered to its reply drawn, frame times and long tasks while reading and scrolling, and switching away and back |
| `web.real.screens` | inbox, All threads, artifacts, merge requests and settings from the sidebar; then the heap, the tab's memory, DOM nodes and listeners over 65 switches |

Times are long tasks, Event Timing's interaction durations (as INP counts them), `requestAnimationFrame` after the first row is in the DOM, and the frames' deltas. Each switch also says when its thread's first page was asked for and answered (Resource Timing), so the daemon's time is told from the page's. Memory is the JS heap after a collection, the DOM's counters (CDP), and the renderer's proportional set size from `/proc` (Linux).

**The tab's memory is a first-class measure.** Some people will have a store like `heavy-desktop.json` on a machine with 8 GB, running the daemon (`real.memory.heaviest` ≤ 2 GiB), the agent CLI and an editor beside the browser. That leaves the tab about 400 MB: the limits are a JS heap under 150 MB and the tab under 400 MB with the heaviest or longest thread open, and growth under 20 MB of heap and 50 MB of tab over a long session.

**Reported, never failed.** The budgets are in `silt-bench`'s table as measured elsewhere (`web.real.*`), each with its parts' limits. The spec prints each part against this machine's limit (the dev limit, and 2.1 times it for times on a cloud session's machine or a runner, as `web.thread`'s), writes them to `target/web-real.json`, and adds a table to a runner's job summary. The gate runs it after the timed specs; a run that doesn't finish prints a line and the gate goes on. A part turns enforced, moved into `perf.spec.ts`'s way of checking, once it's met on every machine.

**The dev limits are what feeling instant takes:** a switch drawn within 200 ms cold and 100 ms warm, any input painted within 100 ms, a long thread drawn within 300 ms and settled within a second, under 200 ms of long tasks for 60 notches of scrolling, a screen within 200 ms.

## Baseline
On a cloud session's machine (4 cores), at the `ci` scale (588 threads, 257,000 deltas), two runs at the head of this record's pull request. The limits shown are the cloud's.

| Part | Two runs | Cloud limit |
|---|---|---|
| `load.listed` | 1.57 s, 1.31 s | < 2.1 s |
| `load.settled` | 1.73 s, 1.42 s (410–456 ms blocked) | < 3.2 s |
| `load.dom` | 34,244 nodes | ≤ 20,000 |
| `list.scroll`, `sidebar.scroll` | 0 ms blocked | < 420 ms |
| `list.filter` | 112, 96 ms | < 210 ms |
| `sidebar.unfold` (589 threads) | 184, 192 ms | < 210 ms |
| `switch.cold` | 191, 200 ms (worst 249–265) | < 420 ms |
| `switch.warm` | 252, 221 ms (worst 737–902) | < 210 ms |
| `switch.rapid` | 184, 240 ms; 1.4–1.6 s blocked over 11 clicks | < 210 ms |
| `switch.behind_slow` | 573, 509 ms | < 420 ms |
| `open.heaviest` drawn, settled | 112, 228 ms; 1.92, 1.85 s | < 630 ms; < 2.1 s |
| `open.longest` drawn, settled | 455, 384 ms; 2.45, 2.27 s (630–700 ms blocked) | < 630 ms; < 2.1 s |
| `open.heaviest`, `.longest` DOM | 50,347; 144,741 nodes | ≤ 15,000 |
| `open.heaviest`, `.longest` heap | 23.7, 74.6 MB | < 150 MB |
| `open.heaviest`, `.longest` tab | 179, 351 MB | < 400 MB |
| `jump.end.longest` | 561, 151 ms blocked | < 420 ms |
| `changes.listed`, `.settled` | 155, 186 ms | < 630 ms, < 2.1 s |
| `folder.counted` | 4.03, 3.88 s (`diff/stats` answered after 3.1 s, 18.5 MB) | < 2.1 s |
| `folder.listed`, `.more` | 149–201 ms; 184–208 ms | < 630 ms; < 210 ms |
| `folder.dom` (1,200 files listed) | 91,287 nodes | ≤ 20,000 |
| `folder.stats_asked` | 1 | ≤ 1 |
| `folder.review` (no ceiling, two runs) | settled after 187, 166 s (one long task of 126 s); tab 6.06, 5.94 GB, heap 1.52 GB, 4,522,540 nodes, 405,000 listeners (#694) | < 2.1 s; tab < 400 MB; ≤ 20,000 |
| `search.typing` | 96, 72 ms | < 210 ms |
| `search.palette` | 2.66, 2.69 s | < 1.05 s |
| `search.results` | 1.40 s, 871 ms | < 1.05 s |
| `live.lag` | 23, 31 ms | < 1.05 s |
| `live.frame_p95` | 16.7, 16.8 ms | < 70 ms |
| `live.switch` (away) | 425 ms (the two runs' 1.29 and 1.23 s timed the sidebar unfolding too) | < 420 ms |
| `screen.threads` | 570, 513 ms | < 420 ms |
| `screen.inbox`, `.artifacts`, `.mrs`, `.settings` | 92–253 ms | < 420 ms |
| `memory.growth` (heap) | 2.7, 2.1 MB | < 20 MB |
| `memory.tab_growth` | 96, 97 MB (to 352–354 MB) | < 50 MB |

What they say:

- **The daemon isn't what's slow.** A thread's first page is answered 15 to 45 ms after it's asked. A cold switch asks for it 90 to 150 ms after the click: a long task of 90 to 120 ms runs first. A warm switch asks for nothing and still takes one long task of 160 to 360 ms.
- **What the page spends it on,** in CPU profiles of an unminified build: parsing each message's Markdown again on every mount (`fromMarkdown`, 660 ms of 1.7 s over four warm switches), the sidebar's every row rendered again on every navigation (`ThreadItem` 266 ms, of it `ago` 186 ms), All threads' every row rendered and then measured (`useStickyTop`'s `getBoundingClientRect`, 105 ms), and a history request for each tool row (`ToolSteps`, 89 requests opening the longest thread).
- **The small thread clicked behind the heaviest** isn't asked for until 357 ms after its click: the page is drawing the heaviest. ADR 0127's "waits for nothing else" holds in the daemon and not in the page.
- **Live streaming keeps up:** a reply is drawn 20 to 30 ms after its hook answers, at 60 frames a second.
- **The tab grows** by about 95 MB over 65 switches while the heap stays flat; DOM nodes go from 66,000 to 77,000 and listeners from 4,500 to 6,000 after collections.

The folder of 191,000 files (#684) was added after the two runs; its rows are from two runs of its own.

## The hosted app
**`web/e2e/hosted.spec.ts`** (project `hosted`) measures the hosted app (`/app/`) the same way: `hosted-fixture.sh` starts a server, signs a machine in with a copy of the store and pushes it all (`silt sync --once`, 257,000 deltas in about 17 s), and the spec signs in from the browser. At no added latency, then at 50 and at 100 ms a round trip (CDP's network emulation, which adds the latency to each request), it times the first load to the sidebar's threads, five cold and six warm switches, and opening the heaviest and the longest, reported as `web.hosted.<rtt>ms.*` against the local daemon's limits: switching to work from another machine through the hosted app should feel as instant.

On a cloud session's machine, on a perf build of `main` with #692, #696, #697 and #712 merged, two runs, beside the local daemon's on the same build:

| Part | 0 ms | 50 ms | 100 ms | Local daemon |
|---|---|---|---|---|
| sidebar listed | 697–857 ms | 600–680 ms | 492–690 ms | 292–509 ms |
| cold switch | 103–140 ms | 116–120 ms | 158–168 ms | 179 ms |
| warm switch | 103–124 ms | 94–96 ms | 158–164 ms | 95 ms |
| heaviest drawn | 125–132 ms | 121–143 ms | 170–196 ms | 163 ms |
| longest drawn | 128–139 ms | 102–167 ms | 164–169 ms | 200 ms |

The hosted app keeps up: a switch costs about one round trip more than its page's answer, as the hosted app asks for less per switch (no agents, approvals or checkouts) and its server answers a page in 10 to 20 ms. A warm switch costs a round trip the daemon's doesn't, as a hosted page keeps no thread warm (ADR 0127); past 100 ms a round trip, keeping them would be what holds a switch under 100 ms.

## Switching machines
**`web/e2e/machines.spec.ts`** (project `machines`) switches machines as the desktop app does (ADR 0136). `machines-fixture.sh` starts two daemons: a laptop with two threads of its own, and a desktop holding a copy of the real-shaped store. The page is given what the desktop app's window gives it: both machines (`__siltBackends`), the one it shows, the other's threads (`__siltThreads`), and the All machines view. A `silt://open` link it asks for is done as the app does it: `silt open --no-browser` against that machine finds its UI, starting its daemon when it's down, and the page goes to that UI at the thread asked for, or at its start. What SSH adds isn't measured. It reports `web.machines.*`: finding the other machine's UI, the machine menu opened, the desktop picked in it, a typical and the heaviest desktop thread opened from the laptop's list, back to the laptop, and a desktop thread with its daemon down. Each switch says when the new page's navigation began, when its HTML came in, and when it was parsed (DOMContentLoaded).

On a cloud session's machine, on a perf build of `m18-perf-2`, two runs:

| Part | Two runs | Cloud limit |
|---|---|---|
| the other machine's UI found, its daemon up | 8, 9 ms | < 210 ms |
| the machine menu opened | 32 ms, under 16 ms | < 210 ms |
| the desktop picked, to its threads listed | 377, 327 ms | < 1.05 s |
| back to a laptop thread | 363, 378 ms | < 1.05 s |
| a typical desktop thread | 607, 447 ms | < 1.05 s |
| the heaviest desktop thread | 527, 541 ms (settled after 2.2, 3.2 s) | < 1.05 s |
| its daemon down | 646, 549 ms (started and found in 63–67 ms) | < 3.2 s |

A switch to another machine takes three to five times one within a machine (113 ms on the same build). Finding the UI takes 10 ms; the page is reloaded on another origin: its navigation begins 76 to 150 ms after the click (part of that the harness's), its HTML takes 5 to 15 ms more, parsing the scripts 90 to 250 ms, and the app's start to its first rows 200 to 350 ms (#768). The desktop app now keeps the pages of machines shown lately (ADR 0198); `web.machines.warm.*` measures a switch to one of them.

## Consequences
- What a person sees on a real-sized store is in every gate's output, with where the time goes: the daemon's answer or the page.
- The gate's perf part takes about four minutes more on a cloud session's machine; it reuses the store `silt-bench` generated.
- The sidebar is unfolded to show each thread clicked, as someone with hundreds of threads in a project does; with it folded, a cold switch is 130 to 160 ms.
- Chromium's `/proc` memory is read only on Linux; elsewhere the tab's memory reads 0 and only the heap counts.

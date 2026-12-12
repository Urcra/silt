# 0193: A diff's stats are paged, and its files are drawn as they're scrolled to

- Status: accepted
- Date: 2026-12-12
- Amends: [ADR 0060](0060-ignored-files-leave-the-thread-and-large-diffs-are-read-by-file.md) (a diff too large to read whole lists its files from their stats)

## Context
ADR 0060 reads a diff too large to read whole one file at a time, and lists its files from `diff/stats`: every file's path, counts and size. On the real-shaped store (ADR 0175), one thread changed 191,592 files and another 201,000:
- `diff/stats` answered 18.5 to 18.7 MB of JSON. The page parsed all of it before showing any count, about 640 ms after the 3.1 s the daemon took (#690).
- The review route listed every file in its sidebar, and its main pane drew 200 more each time More files was clicked. The heaviest thread's review held 2.3 million DOM nodes, a 945 MiB JS heap and a 4.3 to 5.4 GB tab, and then the tab crashed (#694). In the panel, 1,200 listed files were 91,000 nodes.
- Opening that thread asked for its stats 13 times in 30 s while the first ask was still being counted: an event refetched a query whose data was already there, and React Query starts such a fetch over rather than wait for it.

On a machine with 8 GB shared with a browser, an editor and the agent CLI, that tab alone is more than the rest of the system can give it.

## Decision
**`diff/stats` answers a page.** `GET /api/threads/{id}/diff/stats` takes `offset`, `limit` and `filter`, and answers a `DiffStatsPage` (`silt_proto::view`):
- `totals`: what every file of the diff adds up to (files, lines added and removed, the diff's size in bytes), whatever the filter;
- `matched`: how many files the filter matched, all of them without one;
- `offset` and `stats`: the page of files, in the diff's order.

`limit` is 300 unless asked otherwise (`StatsPage::FIRST`), the most files a diff read whole has (`MANY_FILES`). So whether a diff is read whole is decided from the first page's totals, and such a diff's files all come in that page. A page holds at most 2,000 files. `filter` keeps the files whose path holds it, whatever its case, as the review's filter box did in the page.

**The daemon still counts every file once.** Totals need every file's counts. The kept stats (ADR 0169, #657) hold the counted files and their totals, and each ask is answered with the page it names, so another page of the same diff costs a slice rather than a count. Asks that come while a count is under way each wait for that count with their own page. Only the page is serialized: on the 201,000-file thread, 300 files are about 30 KB.

Kept stats answer a diff's first page for 30 s at most, as before (`KEPT_FOR`), since a diff reads things outside the log. A later page or a filtered one is answered from what's kept for the same version of the files however old it is. It lists the files that first page counted, and counting 200,000 again for each page scrolled to took as long as the first count.

**The first page comes before the count.** A diff of more files than one read whole has answers its first page as soon as its files are found, with that page's files counted and `counting: true`. Its `totals` then hold only how many files there are. The page asks again, and that ask waits for the count already under way. So a thread of 200,000 files shows how many it changed and lists its first files while their lines are still being counted.

**The UI draws the rows in view.** `PagedStats` lists a diff's files with a virtualizer in whatever element scrolls around it. It asks for a page of stats only once a row on that page comes into view, and keeps only the pages of rows in view. The Changes panel, a turn's "What this turn changed" and the review route's main pane (`FilesByStats`) use it, and so does the review's sidebar for a diff too large to read whole (`PagedSeenFiles`). The sidebar's filter is asked of the daemon once typing pauses for 200 ms. A diff read whole is listed and drawn as before, from its first page.

**Asked once.** The thread's tab, its panel, its review and the graph read the same first page through one query (`useDiffStats`), keyed by the diff, the filter and the page. The query passes its `AbortSignal`, so a fetch no one shows any more is given up. A view subscribing to a thread's events no longer starts a fetch under way over. The `Refetcher` already let one finish.

**The seen marks read no texts.** The review's `seen` view reads the texts of only the files this person marked seen, after finding the diff's files without reading any (#657's `changes_to_read`). It reads nothing when none is marked. Before, it read every file's text on the agent's side.

**A merge request's diff is paged the same way** (#747). A request's view is made whole, where it already was: by the device showing it, or from the view the server keeps (ADR 0192). What changed is what the page is sent:
- `GET /mrs/{id}` leaves out a diff too large to read whole (`DiffTotals::read_whole`, the same 300 files and 2 MB) and says what it adds up to in `totals`.
- `GET /mrs/{id}/diff/stats?offset=&limit=&filter=` answers a `DiffStatsPage`, and `GET /mrs/{id}/diff?path=` one file's part. Both serving modes answer them, the daemon's `/api` and the server's `/app/api`, from the diff as last shown, cut into its files (`silt_proto::view::SplitDiff`) and kept for 30 s. On a miss they show the request again.
- The request's page lists the files with `PagedSeenFiles` and `FilesByStats`, and a phone reads a file's lines when it's shown.
- A generated summary names the first 20 files the fork changed and says how many more. One naming 20,000 files was 20,000 elements on the page, and went into the target's history with the merge. The page shows the first 800 characters of a longer one, written before this.

Devices still hand the server and each other the whole view, so the sync protocol is unchanged. The web API is answered by the daemon whose binary embeds the UI asking it, and the server has no thread `diff/stats`.

## Consequences
- The Changes tab and review of any thread draw their first screen from one page, and the tab holds the rows on screen, however many files the diff has.
- A large diff's first page still waits for its files to be found in the files' side's turn (#656 makes that cheaper), but not for their lines to be counted. Its line counts show once they are. Pages after the first come from what's kept.
- Scrolling far into a large diff asks for each page it passes over. Pages scrolled past are let go of and asked for again if scrolled back to.
- Jumping to a file of a large diff from the review's sidebar doesn't scroll the main pane to it, as before: only a diff read whole is laid out file by file.

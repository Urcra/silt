import type { QueryClient } from '@tanstack/react-query'
import type { EarlyAnswer } from './early'
import type { HistoryPage } from './api'
import { fromPage, historyKey } from './historyLoad'
import { keys } from './query'

/** The reads whose answers the first render can draw from, by the query each fills. */
const SEEDED: [string, readonly unknown[]][] = [
  ['/api/threads', keys.threads],
  ['/api/projects', keys.projects],
  ['/api/status', keys.status],
  ['/api/workspaces', keys.workspaces],
  ['/api/inbox', keys.inbox(false)],
  ['/api/mrs', keys.mrs],
  ['/api/asks', keys.asks],
]

/** The read of `path` `early.ts` started, if there is one not yet taken: each is taken once. */
export function takeEarly(path: string): Promise<EarlyAnswer> | undefined {
  const reads = window.siltEarly
  const read = reads?.get(path)
  if (!read) return undefined
  reads!.delete(path)
  const thread = historyOf(path)
  if (!thread) used = true
  else if (!historiesHeard.delete(thread)) historiesTaken.add(thread)
  return read.answer
}

/** The thread whose history's last page `path` reads, as `early.ts` asks it. */
function historyOf(path: string): string | undefined {
  return path.match(/^\/api\/threads\/([0-9a-f]{32})\/history\?tail=\d+$/)?.[1]
}

/** The threads whose history was answered from an early read, not yet read again since the page listened for them. */
const historiesTaken = new Set<string>()
/** The threads the page listened for while their early history read was still out: taking it needs nothing more. */
const historiesHeard = new Set<string>()

/**
 * The page now listens for `thread`. Its history read early, before it listened, may miss what changed in between, as
 * an agent's turn ending: it's read again once it's in, from the version it holds, which costs what changed. Returns
 * what stops waiting for it.
 */
export function historyHeard(queries: QueryClient, thread: string): () => void {
  const taken = historiesTaken.delete(thread)
  const out = !taken && [...(window.siltEarly?.keys() ?? [])].some((path) => historyOf(path) === thread)
  if (!taken && !out) return () => undefined
  if (out) historiesHeard.add(thread)
  const queryKey = keys.history(thread)
  const ready = () =>
    queries.isFetching({ queryKey }) === 0 && queries.getQueriesData({ queryKey }).some(([, data]) => data !== undefined)
  const again = () => void queries.invalidateQueries({ queryKey })
  if (ready()) {
    again()
    return () => undefined
  }
  const stop = queries.getQueryCache().subscribe(() => {
    if (!ready()) return
    stop()
    again()
  })
  return stop
}

/**
 * Whether the queries the early answers filled are still to be read again once the event socket listens: a view
 * subscribing meanwhile needn't read them again itself.
 */
export function earlyStillUnheard(): boolean {
  return used
}

/** Whether an early answer was drawn from or taken. */
let used = false

/**
 * The event socket opened for the first time. The early answers were read before it listened, so what changed in
 * between went unheard: the queries they filled are read again, which the listing's ETag answers with `304` when
 * nothing did. Those not taken are dropped, for the app to read afresh.
 */
export function earlyUnheard(queries: QueryClient) {
  // A thread's history is kept for its page, which may load after the socket listens: it's read again once it's in
  // and the page listens for the thread (`historyHeard`).
  for (const path of [...(window.siltEarly?.keys() ?? [])]) if (!historyOf(path)) window.siltEarly!.delete(path)
  if (!used) return
  used = false
  // Once the page is idle: what changed in so short a window can wait out the first screen's drawing, and on a thread's
  // page its first page drawn, which these would otherwise read and draw beside.
  const again = () => {
    for (const [, key] of SEEDED) void queries.invalidateQueries({ queryKey: key, exact: true })
    void queries.invalidateQueries({ queryKey: keys.themes, exact: true })
  }
  const idle = () => {
    if ('requestIdleCallback' in window) requestIdleCallback(again, { timeout: 1000 })
    else setTimeout(again, 100)
  }
  const thread = window.location.pathname.match(/\/t\/([0-9a-f]{32})(?:\/|$)/)?.[1]
  const drawn = () => queries.getQueriesData({ queryKey: keys.history(thread ?? '') }).some(([, data]) => data !== undefined)
  if (!thread || drawn()) return idle()
  const stop = queries.getQueryCache().subscribe(() => {
    if (!drawn()) return
    stop()
    idle()
  })
  // A thread that never draws, as one not found, holds them back no longer than this.
  setTimeout(() => {
    stop()
    idle()
  }, 2000)
}

/** How long the first render waits for early answers: drawing the list in one render saves more than this. */
const WAIT_MS = 30

/**
 * Waits up to `WAIT_MS` for the early answers the first render draws from. Their requests are usually done by the time
 * the app's scripts have run, but reading them takes a turn or two of the page's tasks.
 */
export async function earlyAnswers(): Promise<void> {
  const reads = window.siltEarly
  if (!reads) return
  const answers = [...SEEDED.map(([path]) => path), ...[...reads.keys()].filter(historyOf)].flatMap(
    (path) => reads.get(path)?.answer ?? [],
  )
  await Promise.race([Promise.all(answers), new Promise((done) => setTimeout(done, WAIT_MS))])
}

/**
 * Puts the early answers already in into the queries they answer, before the first render, so it draws the list
 * rather than a skeleton and a second render the list. Those still on their way are taken by the requests.
 */
export function seedEarly(queries: QueryClient) {
  const reads = window.siltEarly
  if (!reads) return
  // A thread's page draws its first page in the app's first render too, read again once the page listens for it.
  for (const [path, read] of reads) {
    const thread = historyOf(path)
    if (!thread || !read.settled?.ok) continue
    reads.delete(path)
    historiesTaken.add(thread)
    queries.setQueryData(historyKey(thread), fromPage(read.settled.data as HistoryPage))
  }
  for (const [path, key] of SEEDED) {
    const settled = reads.get(path)?.settled
    if (!settled?.ok) continue
    reads.delete(path)
    used = true
    queries.setQueryData(key, settled.data)
  }
}

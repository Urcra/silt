import type { QueryClient } from '@tanstack/react-query'
import type { EarlyAnswer } from './early'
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
  used = true
  return read.answer
}

/** Whether an early answer was drawn from or taken. */
let used = false

/**
 * The event socket opened for the first time. The early answers were read before it listened, so what changed in
 * between went unheard: the queries they filled are read again, which the listing's ETag answers with `304` when
 * nothing did. Those not taken are dropped, for the app to read afresh.
 */
export function earlyUnheard(queries: QueryClient) {
  window.siltEarly?.clear()
  window.siltEarly = undefined
  if (!used) return
  used = false
  // Once the page is idle: what changed in so short a window can wait out the first screen's drawing.
  const again = () => {
    for (const [, key] of SEEDED) void queries.invalidateQueries({ queryKey: key, exact: true })
    void queries.invalidateQueries({ queryKey: keys.themes, exact: true })
  }
  if ('requestIdleCallback' in window) requestIdleCallback(again, { timeout: 1000 })
  else setTimeout(again, 100)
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
  const answers = SEEDED.flatMap(([path]) => reads.get(path)?.answer ?? [])
  await Promise.race([Promise.all(answers), new Promise((done) => setTimeout(done, WAIT_MS))])
}

/**
 * Puts the early answers already in into the queries they answer, before the first render, so it draws the list
 * rather than a skeleton and a second render the list. Those still on their way are taken by the requests.
 */
export function seedEarly(queries: QueryClient) {
  const reads = window.siltEarly
  if (!reads) return
  for (const [path, key] of SEEDED) {
    const settled = reads.get(path)?.settled
    if (!settled?.ok) continue
    reads.delete(path)
    used = true
    queries.setQueryData(key, settled.data)
  }
}

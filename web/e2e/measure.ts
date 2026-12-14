import { execFileSync } from 'node:child_process'
import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { type CDPSession, type Page, expect } from '@playwright/test'

// What the browser's budgets on the real-shaped store measure with (ADR 0179): the page's own timing, its memory,
// switching threads from the sidebar, and a report of each part against this machine's limit, never failed.

export const ACTIONS = process.env.GITHUB_ACTIONS === 'true'
export const MACHINE =
  process.env.SILT_BENCH_MACHINE ?? (ACTIONS ? 'ci' : process.env.CLAUDE_CODE_REMOTE === 'true' ? 'cloud' : 'dev')
/** A cloud session's machine and a runner are about twice as slow as the development machine (ADRs 0037, 0126). */
export const SLOWER = MACHINE === 'dev' ? 1 : 2.1

/** One measurement, against its limit on this machine. */
export interface Result {
  name: string
  value: number
  unit: string
  limit: number
  note: string
}

/** Collects a spec's measurements, printing each, and writes them out at its end as `target/<file>.json`. */
export function reporter(family: string, file: string) {
  const results: Result[] = []
  /** Records one measurement against its dev limit, scaled for this machine; never fails. */
  const report = (name: string, value: number, unit: 'ms' | 'MB' | 'nodes' | 'count', devLimit: number, note = '') => {
    const limit = unit === 'ms' ? devLimit * SLOWER : devLimit
    results.push({ name, value, unit, limit, note })
    const verdict = value < limit ? 'within' : 'OVER'
    console.log(
      `${name}: ${value.toFixed(unit === 'MB' ? 1 : 0)} ${unit} (limit ${limit.toFixed(0)} ${unit}, ${verdict}) ${note}`,
    )
  }
  const write = () => {
    const out = join(import.meta.dirname, '..', '..', 'target', `${file}.json`)
    mkdirSync(join(out, '..'), { recursive: true })
    writeFileSync(out, JSON.stringify({ machine: MACHINE, results }, null, 2))
    const table = [
      `### ${family} on ${MACHINE} limits (pending, ADR 0179)`,
      '',
      '| Budget | Measured | Limit | |',
      '|---|---|---|---|',
      ...results.map(
        (r) =>
          `| \`${r.name}\` | ${r.value.toFixed(r.unit === 'MB' ? 1 : 0)} ${r.unit} | < ${r.limit.toFixed(0)} ${r.unit} | ${r.value < r.limit ? '' : 'over'} ${r.note} |`,
      ),
    ].join('\n')
    console.log(table)
    if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${table}\n`)
  }
  return { report, results, write }
}

/** What the page keeps of its own timing, from its first script on. */
export const INSTRUMENT = () => {
  const perf = {
    longTasks: [] as { start: number; duration: number }[],
    events: [] as { name: string; start: number; duration: number; delay: number }[],
    lastMutation: 0,
  }
  ;(window as unknown as { perf: typeof perf }).perf = perf
  // A switch asks for dozens of things; the default 250 entries fill in a few.
  performance.setResourceTimingBufferSize(1_000_000)
  new PerformanceObserver((list) => {
    for (const entry of list.getEntries()) perf.longTasks.push({ start: entry.startTime, duration: entry.duration })
  }).observe({ type: 'longtask', buffered: true })
  new PerformanceObserver((list) => {
    for (const entry of list.getEntries() as PerformanceEventTiming[]) {
      if (!entry.interactionId) continue
      perf.events.push({
        name: entry.name,
        start: entry.startTime,
        duration: entry.duration,
        delay: entry.processingStart - entry.startTime,
      })
    }
  }).observe({ type: 'event', durationThreshold: 16, buffered: true } as PerformanceObserverInit)
  document.addEventListener('DOMContentLoaded', () => {
    new MutationObserver(() => (perf.lastMutation = performance.now())).observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
    })
  })
}

export type Perf = {
  longTasks: { start: number; duration: number }[]
  events: { name: string; start: number; duration: number; delay: number }[]
  lastMutation: number
}

export const now = (page: Page) => page.evaluate(() => performance.now())

/** Long tasks since `since`, in the page's clock: their total and the longest. */
export async function blocked(page: Page, since: number): Promise<{ total: number; longest: number; count: number }> {
  const tasks = await page.evaluate(
    (since) => (window as unknown as { perf: Perf }).perf.longTasks.filter((t) => t.start >= since),
    since,
  )
  return {
    total: tasks.reduce((sum, t) => sum + t.duration, 0),
    longest: Math.max(0, ...tasks.map((t) => t.duration)),
    count: tasks.length,
  }
}

/** The slowest interaction since `since`, input to the next paint, as INP counts it. */
export async function worstInteraction(page: Page, since: number): Promise<{ duration: number; delay: number }> {
  const events = await page.evaluate(
    (since) => (window as unknown as { perf: Perf }).perf.events.filter((e) => e.start >= since),
    since,
  )
  return {
    duration: Math.max(0, ...events.map((e) => e.duration)),
    delay: Math.max(0, ...events.map((e) => e.delay)),
  }
}

/** Until the page has drawn nothing for `quiet` ms: when it last did, in its clock. */
export async function settled(page: Page, quiet = 1000, cap = 30_000): Promise<number> {
  return page.evaluate(
    ({ quiet, cap }) =>
      new Promise<number>((resolve) => {
        const started = performance.now()
        const perf = (window as unknown as { perf: Perf }).perf
        const tick = () => {
          const at = performance.now()
          if (at - Math.max(perf.lastMutation, started) >= quiet || at - started > cap)
            resolve(Math.max(perf.lastMutation, started))
          else setTimeout(tick, 50)
        }
        tick()
      }),
    { quiet, cap },
  )
}

export async function cdpOf(page: Page): Promise<CDPSession> {
  return page.context().newCDPSession(page)
}

/** The JS heap after a collection, and the DOM's size. */
export async function memory(cdp: CDPSession): Promise<{ heapMb: number; nodes: number; listeners: number }> {
  await cdp.send('HeapProfiler.collectGarbage')
  const { usedSize } = (await cdp.send('Runtime.getHeapUsage')) as { usedSize: number }
  const counters = (await cdp.send('Memory.getDOMCounters')) as { nodes: number; jsEventListeners: number }
  return { heapMb: usedSize / 1024 / 1024, nodes: counters.nodes, listeners: counters.jsEventListeners }
}

/** The tab's whole memory, as the OS counts it: the proportional set size of Chromium's renderer processes, of which
 * this run has the one page's. Linux only; elsewhere 0. */
export function tabMb(): number {
  try {
    const pids = execFileSync('pgrep', ['-f', '--', '--type=renderer'], { encoding: 'utf8' }).trim().split('\n').filter(Boolean)
    let kb = 0
    for (const pid of pids) {
      try {
        const rollup = execFileSync('cat', [`/proc/${pid}/smaps_rollup`], { encoding: 'utf8' })
        kb += Number(/^Pss:\s+(\d+)/m.exec(rollup)?.[1] ?? 0)
      } catch {
        // Gone.
      }
    }
    return kb / 1024
  } catch {
    return 0
  }
}

/** Clicks what `click` clicks and waits for thread `id`'s history to draw a row, timing it in the page from the
 * click: `drawn` its first rows, `settled` the last change to the page before a second of quiet. */
export async function switchTo(page: Page, id: string, click: () => Promise<void>, settle = true) {
  await page.evaluate(() => {
    for (const old of document.querySelectorAll('[data-testid="history"]')) old.setAttribute('data-old', '')
    const timed = window as unknown as { clicked?: number; drawn?: number }
    timed.clicked = undefined
    timed.drawn = undefined
    document.addEventListener('click', () => (timed.clicked = performance.now()), { capture: true, once: true })
  })
  await click()
  await page.waitForFunction(
    (id) => {
      const timed = window as unknown as { clicked?: number; drawn?: number }
      if (timed.drawn !== undefined) return true
      if (!location.pathname.includes(`/t/${id}`)) return false
      const history = document.querySelector('[data-testid="history"]:not([data-old])')
      if (!history?.querySelector('[data-index]')) return false
      requestAnimationFrame(() => (timed.drawn ??= performance.now()))
      return false
    },
    id,
    { timeout: 120_000, polling: 'raf' },
  )
  const { clicked, drawn } = await page.evaluate(() => {
    const timed = window as unknown as { clicked: number; drawn: number }
    return { clicked: timed.clicked, drawn: timed.drawn }
  })
  const done = settle ? await settled(page) : drawn
  // When the thread's first page was asked for and answered, to tell the daemon's time from the page's.
  const page1 = await page.evaluate(
    ({ id, clicked }) => {
      const asked = performance
        .getEntriesByType('resource')
        .find(
          (entry) => entry.startTime >= clicked && entry.name.includes(`/threads/${id}`) && entry.name.includes('history?tail='),
        )
      return asked
        ? { asked: asked.startTime - clicked, answered: (asked as PerformanceResourceTiming).responseEnd - clicked }
        : null
    },
    { id, clicked },
  )
  const split = page1
    ? `first page asked at ${page1.asked.toFixed(0)} ms, answered at ${page1.answered.toFixed(0)} ms`
    : 'no page asked'
  return { clicked, drawn: drawn - clicked, settled: Math.max(done, drawn) - clicked, split }
}

/** The sidebar's buttons that show more threads: a project's older ones, the older projects, folded projects. */
export function unfolders(page: Page) {
  const nav = page.getByRole('navigation', { name: 'projects' })
  return nav
    .locator('button[aria-expanded="false"]')
    .filter({ hasText: /^(Show \d+ |Older projects)/ })
    .or(nav.locator('section > div > button[aria-expanded="false"]'))
}

/** Where in the sidebar's list each thread's row was last drawn. */
const drawnAt = new Map<string, number>()

/** Shows thread `id`'s link in the sidebar, unfolding its project and its older threads, and gives it. A long list
 * draws only the rows in view, so look a link up again before each click rather than holding it across clicks. */
export async function sidebarLink(page: Page, id: string) {
  const nav = page.getByRole('navigation', { name: 'projects' })
  const link = nav.locator(`a[href*="/t/${id}"]`)
  for (let tries = 0; tries < 40 && (await link.count()) === 0; tries++) {
    const folded = unfolders(page)
    if ((await folded.count()) === 0) break
    await folded.first().click()
  }
  // Go back to where the row was drawn, else look down the list for it.
  const was = drawnAt.get(id)
  if ((await link.count()) === 0 && was !== undefined) {
    await nav.evaluate(async (list, top) => {
      list.scrollTop = top
      await new Promise(requestAnimationFrame)
    }, was)
  }
  if ((await link.count()) === 0) {
    await nav.evaluate((list) => (list.scrollTop = 0))
    for (let step = 0; step < 400 && (await link.count()) === 0; step++) {
      const atEnd = await nav.evaluate(async (list) => {
        const before = list.scrollTop
        list.scrollTop += list.clientHeight * 0.8
        await new Promise(requestAnimationFrame)
        return list.scrollTop === before
      })
      if (atEnd) break
    }
  }
  await expect(link).toHaveCount(1)
  await link.scrollIntoViewIfNeeded()
  drawnAt.set(id, await nav.evaluate((list) => list.scrollTop))
  return link
}

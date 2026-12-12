import { execFileSync } from 'node:child_process'
import { appendFileSync, existsSync, mkdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { type CDPSession, type Page, expect, test } from '@playwright/test'
import { SILT, runFixture, teardown } from './fixture'
// @ts-expect-error: a plain module shared with the fixture script.
import { round as liveRound } from './real-transcript.mjs'

// The `web.real.*` budgets (ADR 0179): what a person sees in the browser on the store shaped like real use (ADR 0175),
// on the perf build. Reported, never failed: each line says what was measured against the limit on this machine,
// and the run's numbers go to `target/web-real.json` for the issues that take them on.

const ACTIONS = process.env.GITHUB_ACTIONS === 'true'
const MACHINE = process.env.SILT_BENCH_MACHINE ?? (ACTIONS ? 'ci' : process.env.CLAUDE_CODE_REMOTE === 'true' ? 'cloud' : 'dev')
/** A cloud session's machine and a runner are about twice as slow as the development machine (ADRs 0037, 0126). */
const SLOWER = MACHINE === 'dev' ? 1 : 2.1

interface Held {
  url: string
  siltHome: string
  work: string
  live: { thread: string; session: string; cwd: string; transcript: string }
  /** The thread in the folder of 191,000 files, as `silt track` printed it. */
  folder: string
  held: {
    picks: Record<'small' | 'typical' | 'heaviest' | 'longest' | 'starting', { id: string; deltas: number }>
    threads: { id: string; deltas: number; in_project: boolean; checkout: boolean; files: number }[]
  }
}

let world: Held
const results: { name: string; value: number; unit: string; limit: number; note: string }[] = []

/** Records one measurement against its dev limit, scaled for this machine; never fails. */
function report(name: string, value: number, unit: 'ms' | 'MB' | 'nodes' | 'count', devLimit: number, note = '') {
  const limit = unit === 'ms' ? devLimit * SLOWER : devLimit
  results.push({ name, value, unit, limit, note })
  const verdict = value < limit ? 'within' : 'OVER'
  console.log(`${name}: ${value.toFixed(unit === 'MB' ? 1 : 0)} ${unit} (limit ${limit.toFixed(0)} ${unit}, ${verdict}) ${note}`)
}

/** The store is silt-bench's, built beside the `silt` measured: `cargo build --profile perf -p silt-cli -p silt-bench`. */
const BENCH = process.env.SILT_BENCH ?? join(dirname(SILT), 'silt-bench')
test.skip(!existsSync(BENCH), `needs silt-bench beside ${SILT}`)

test.beforeAll(() => {
  test.setTimeout(20 * 60_000)
  world = JSON.parse(runFixture('real-fixture.sh', { ...process.env, SILT })) as Held
})

test.afterAll(() => {
  if (!world) return
  teardown(SILT, world.work, [world.siltHome])
  const out = join(import.meta.dirname, '..', '..', 'target', 'web-real.json')
  mkdirSync(join(out, '..'), { recursive: true })
  writeFileSync(out, JSON.stringify({ machine: MACHINE, results }, null, 2))
  const table = [
    `### web.real.* on ${MACHINE} limits (pending, ADR 0179)`,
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
})

/** What the page keeps of its own timing, from its first script on. */
const INSTRUMENT = () => {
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

type Perf = {
  longTasks: { start: number; duration: number }[]
  events: { name: string; start: number; duration: number; delay: number }[]
  lastMutation: number
}

const now = (page: Page) => page.evaluate(() => performance.now())

/** Long tasks since `since`, in the page's clock: their total and the longest. */
async function blocked(page: Page, since: number): Promise<{ total: number; longest: number; count: number }> {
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
async function worstInteraction(page: Page, since: number): Promise<{ duration: number; delay: number }> {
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
async function settled(page: Page, quiet = 1000, cap = 30_000): Promise<number> {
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

async function cdpOf(page: Page): Promise<CDPSession> {
  return page.context().newCDPSession(page)
}

/** The JS heap after a collection, and the DOM's size. */
async function memory(cdp: CDPSession): Promise<{ heapMb: number; nodes: number; listeners: number }> {
  await cdp.send('HeapProfiler.collectGarbage')
  const { usedSize } = (await cdp.send('Runtime.getHeapUsage')) as { usedSize: number }
  const counters = (await cdp.send('Memory.getDOMCounters')) as { nodes: number; jsEventListeners: number }
  return { heapMb: usedSize / 1024 / 1024, nodes: counters.nodes, listeners: counters.jsEventListeners }
}

/** The tab's whole memory, as the OS counts it: the proportional set size of Chromium's renderer processes, of which
 * this run has the one page's. Linux only; elsewhere 0. */
function tabMb(): number {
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

async function open(page: Page, path = '/'): Promise<void> {
  await page.addInitScript(INSTRUMENT)
  const url = new URL(world.url)
  await page.goto(`${url.origin}${path}${url.search}${url.hash}`)
}

/** Clicks what `click` clicks and waits for thread `id`'s history to draw a row, timing it in the page from the
 * click: `drawn` its first rows, `settled` the last change to the page before a second of quiet. */
async function switchTo(page: Page, id: string, click: () => Promise<void>, settle = true) {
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
function unfolders(page: Page) {
  const nav = page.getByRole('navigation', { name: 'projects' })
  return nav
    .locator('button[aria-expanded="false"]')
    .filter({ hasText: /^(Show \d+ |Older projects)/ })
    .or(nav.locator('section > div > button[aria-expanded="false"]'))
}

/** Where in the sidebar's list each thread's row was last drawn. */
const drawnAt = new Map<string, number>()

/** Shows thread `id`'s link in the sidebar, unfolding its project and its older threads, and gives it. */
async function sidebarLink(page: Page, id: string) {
  const nav = page.getByRole('navigation', { name: 'projects' })
  const link = nav.locator(`a[href*="/t/${id}"]`)
  for (let tries = 0; tries < 40 && (await link.count()) === 0; tries++) {
    const folded = unfolders(page)
    if ((await folded.count()) === 0) break
    await folded.first().click()
  }
  // A long list draws only the rows in view: go back to where the row was drawn, else look down the list for it.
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
        const was = list.scrollTop
        list.scrollTop += list.clientHeight * 0.8
        await new Promise(requestAnimationFrame)
        return list.scrollTop === was
      })
      if (atEnd) break
    }
  }
  await expect(link).toHaveCount(1)
  await link.scrollIntoViewIfNeeded()
  drawnAt.set(id, await nav.evaluate((list) => list.scrollTop))
  return link
}

const picks = () => world.held.picks

/** The tab's memory past which the review of 201,000 files is stopped. */
const REVIEW_CEILING_MB = 2048

/** The whole id of a thread `silt track` printed the end of. */
async function fullId(short: string, title: string): Promise<string> {
  const base = new URL(world.url)
  const token = base.hash.replace('#token=', '')
  const listed = (await (
    await fetch(`${base.origin}/api/threads`, { headers: { Authorization: `Bearer ${token}` } })
  ).json()) as {
    id: string
    title?: string
  }[]
  const id = (listed.find((thread) => thread.id.endsWith(short)) ?? listed.find((thread) => thread.title?.includes(title)))?.id
  if (!id) throw new Error(`thread ${short} isn't among the ${listed.length} listed`)
  return id
}

/** Ordinary threads in projects, by how many deltas they hold. */
function ordinary(count: number) {
  const special = new Set(Object.values(picks()).map((p) => p.id))
  const pool = world.held.threads.filter((t) => t.in_project && !special.has(t.id))
  const step = Math.max(1, Math.floor(pool.length / count))
  return pool.filter((_, at) => at % step === 0).slice(0, count)
}

test('first load: the thread list, its scrolling and its filter', async ({ page }) => {
  test.setTimeout(5 * 60_000)
  await open(page, '/threads')
  const rows = page.getByTestId('threads').getByRole('row')
  await expect(rows.nth(20)).toBeVisible({ timeout: 120_000 })
  const listed = await page.evaluate(() => performance.now())
  const nav = await page.evaluate(() => (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming).startTime)
  const quiet = await settled(page)
  const load = await blocked(page, 0)
  const cdp = await cdpOf(page)
  const mem = await memory(cdp)
  const count = await rows.count()
  report('web.real.load.listed', listed - nav, 'ms', 1000, `${count} rows`)
  report(
    'web.real.load.settled',
    quiet - nav,
    'ms',
    1500,
    `${load.total.toFixed(0)} ms blocked, longest ${load.longest.toFixed(0)} ms`,
  )
  report('web.real.load.dom', mem.nodes, 'nodes', 20_000, `${mem.heapMb.toFixed(0)} MB heap`)

  // Scrolling the whole list, as a person looks down it.
  const table = page.getByTestId('threads')
  const box = await table.boundingBox()
  await page.mouse.move((box?.x ?? 0) + (box?.width ?? 0) / 2, 400)
  let since = await now(page)
  for (let notch = 0; notch < 60; notch++) {
    await page.mouse.wheel(0, 600)
    await page.waitForTimeout(16)
  }
  await page.waitForTimeout(300)
  const scroll = await blocked(page, since)
  report('web.real.list.scroll', scroll.total, 'ms', 200, `60 notches, longest ${scroll.longest.toFixed(0)} ms`)

  // Filtering it, typed as a person types.
  since = await now(page)
  await page.getByRole('textbox', { name: 'filter threads' }).click()
  await page.keyboard.type('frontier', { delay: 120 })
  await page.waitForTimeout(500)
  const typed = await worstInteraction(page, since)
  const typing = await blocked(page, since)
  report('web.real.list.filter', typed.duration, 'ms', 100, `worst key to paint; ${typing.total.toFixed(0)} ms blocked`)
})

test('the sidebar: first load to every project listed, and scrolling it', async ({ page }) => {
  test.setTimeout(5 * 60_000)
  await open(page, '/new')
  const nav = page.getByRole('navigation', { name: 'projects' })
  await expect(nav.locator('a[href*="/t/"]').first()).toBeVisible({ timeout: 120_000 })
  const shown = await now(page)
  const start = await page.evaluate(
    () => (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming).startTime,
  )
  report('web.real.sidebar.shown', shown - start, 'ms', 1000)
  // Unfold everything, as someone looking for an old thread does.
  const since = await now(page)
  for (let tries = 0; tries < 40; tries++) {
    const folded = unfolders(page)
    if ((await folded.count()) === 0) break
    await folded.first().click()
  }
  const unfolded = await worstInteraction(page, since)
  const links = await nav.locator('a[href*="/t/"]').count()
  report('web.real.sidebar.unfold', unfolded.duration, 'ms', 100, `worst unfold to paint, ${links} threads listed`)
  const box = await nav.boundingBox()
  await page.mouse.move((box?.x ?? 0) + (box?.width ?? 0) / 2, 400)
  const scrolling = await now(page)
  for (let notch = 0; notch < 60; notch++) {
    await page.mouse.wheel(0, 600)
    await page.waitForTimeout(16)
  }
  await page.waitForTimeout(300)
  const scroll = await blocked(page, scrolling)
  report('web.real.sidebar.scroll', scroll.total, 'ms', 200, `60 notches, longest ${scroll.longest.toFixed(0)} ms`)
})

test('switching thread to thread, cold, warm, rapid, and behind a slow one', async ({ page }) => {
  test.setTimeout(10 * 60_000)
  const threads = ordinary(6)
  await open(page, `/t/${threads[0]!.id}`)
  await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)

  const cold: number[] = []
  const coldSettled: number[] = []
  const splits: string[] = []
  for (const thread of threads.slice(1)) {
    const link = await sidebarLink(page, thread.id)
    const timed = await switchTo(page, thread.id, () => link.click())
    cold.push(timed.drawn)
    coldSettled.push(timed.settled)
    splits.push(timed.split)
  }
  const warm: number[] = []
  for (const thread of threads) {
    const link = await sidebarLink(page, thread.id)
    warm.push((await switchTo(page, thread.id, () => link.click())).drawn)
  }
  const median = (values: number[]) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)]!
  report(
    'web.real.switch.cold',
    median(cold),
    'ms',
    200,
    `median of ${cold.length}, worst ${Math.max(...cold).toFixed(0)} ms; ${splits[0]}`,
  )
  report('web.real.switch.cold.settled', median(coldSettled), 'ms', 500, `worst ${Math.max(...coldSettled).toFixed(0)} ms`)
  report('web.real.switch.warm', median(warm), 'ms', 100, `median of ${warm.length}, worst ${Math.max(...warm).toFixed(0)} ms`)

  // Back and forth between two threads as fast as someone comparing them.
  const [a, b] = [threads[1]!, threads[2]!]
  await sidebarLink(page, a.id)
  await sidebarLink(page, b.id)
  const since = await now(page)
  for (let at = 0; at < 10; at++) {
    await (await sidebarLink(page, (at % 2 === 0 ? a : b).id)).click()
    await page.waitForTimeout(80)
  }
  const last = await switchTo(page, a.id, async () => (await sidebarLink(page, a.id)).click(), false)
  const rapid = await worstInteraction(page, since)
  const rapidBlocked = await blocked(page, since)
  report(
    'web.real.switch.rapid',
    rapid.duration,
    'ms',
    100,
    `worst click to paint of 11; last drawn in ${last.drawn.toFixed(0)} ms; ${rapidBlocked.total.toFixed(0)} ms blocked`,
  )

  // ADR 0127: a click on a small thread right after one on the heaviest, still loading, waits for nothing else.
  await sidebarLink(page, picks().heaviest.id)
  await sidebarLink(page, picks().small.id)
  const behind = await switchTo(page, picks().small.id, async () => {
    // Both rows are drawn when the list holds them; looking one up again between the clicks would stretch the 30 ms.
    const nav = page.getByRole('navigation', { name: 'projects' })
    const small = nav.locator(`a[href*="/t/${picks().small.id}"]`)
    await (await sidebarLink(page, picks().heaviest.id)).click()
    await page.waitForTimeout(30)
    await ((await small.count()) > 0 ? small : await sidebarLink(page, picks().small.id)).click()
  })
  report('web.real.switch.behind_slow', behind.drawn, 'ms', 200, `small thread clicked 30 ms after the heaviest; ${behind.split}`)
})

/** Past this, a jump to a thread's ends is taken for a page that stopped answering. */
const JUMP_DEADLINE_MS = 90_000

/** `promise`'s value, or `undefined` once `ms` pass without one. */
async function deadline<T>(promise: Promise<T>, ms: number): Promise<T | undefined> {
  let timer: NodeJS.Timeout | undefined
  const late = new Promise<undefined>((resolve) => (timer = setTimeout(() => resolve(undefined), ms)))
  try {
    return await Promise.race([promise, late])
  } finally {
    clearTimeout(timer)
  }
}

/** Scrolls an open thread to its very start, then back to its end, reporting how long each took. */
async function jumpToEnds(page: Page, which: string): Promise<true> {
  const history = page.getByTestId('history')
  const scroller = history.locator('xpath=ancestor::*[contains(@class,"overflow-y-auto") or contains(@class,"overflow-auto")][1]')
  await history.click({ position: { x: 5, y: 5 }, timeout: 2000 }).catch(() => undefined)
  let jumpStart = await now(page)
  await scroller.evaluate((el) => el.scrollTo({ top: 0 }))
  const reachedTop = await page
    .waitForFunction(
      () => {
        const el = document.querySelector('[data-testid="history"]')?.closest('.overflow-y-auto, .overflow-auto')
        if (!el) return false
        if (el.scrollTop > 50) el.scrollTo({ top: 0 })
        return document.querySelector('[data-testid="history"] [data-index="0"]') !== null && el.scrollTop <= 50
      },
      undefined,
      { timeout: 60_000, polling: 100 },
    )
    .then(() => true)
    .catch(() => false)
  const toTop = (await now(page)) - jumpStart
  report(
    `web.real.jump.top.${which}`,
    reachedTop ? toTop : 60_000,
    'ms',
    1000,
    reachedTop ? '' : 'never reached its start in 60 s',
  )
  jumpStart = await now(page)
  await scroller.evaluate((el) => el.scrollTo({ top: el.scrollHeight }))
  await page.keyboard.press('End')
  await page.waitForTimeout(50)
  await settled(page, 300)
  const toEnd = (await now(page)) - jumpStart
  const endBlocked = await blocked(page, jumpStart)
  report(`web.real.jump.end.${which}`, endBlocked.total, 'ms', 200, `blocked; settled after ${toEnd.toFixed(0)} ms`)
  return true
}

for (const which of ['heaviest', 'longest'] as const) {
  test(`opening the ${which} thread: first paint, scrolling, memory, and jumping to its ends`, async ({ page }) => {
    test.setTimeout(10 * 60_000)
    const target = picks()[which]
    const from = ordinary(1)[0]!
    await open(page, `/t/${from.id}`)
    await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
    await settled(page)
    const cdp = await cdpOf(page)
    const before = await memory(cdp)
    const link = await sidebarLink(page, target.id)
    const timed = await switchTo(page, target.id, () => link.click())
    const opening = await blocked(page, timed.clicked)
    report(`web.real.open.${which}`, timed.drawn, 'ms', 300, `${target.deltas} deltas; ${timed.split}`)
    report(
      `web.real.open.${which}.settled`,
      timed.settled,
      'ms',
      1000,
      `${opening.total.toFixed(0)} ms blocked, longest ${opening.longest.toFixed(0)} ms`,
    )

    // Scrolling works once a wheel notch moves the history within a frame or two.
    const history = page.getByTestId('history')
    const scroller = history.locator(
      'xpath=ancestor::*[contains(@class,"overflow-y-auto") or contains(@class,"overflow-auto")][1]',
    )
    const box = await history.boundingBox()
    await page.mouse.move((box?.x ?? 0) + (box?.width ?? 0) / 2, 400)
    const scrollStart = await now(page)
    const top = await scroller.evaluate((el) => el.scrollTop).catch(() => 0)
    await page.mouse.wheel(0, -600)
    await page
      .waitForFunction(
        (top) => {
          const el = document.querySelector('[data-testid="history"]')?.closest('.overflow-y-auto, .overflow-auto')
          return el !== null && el !== undefined && el.scrollTop !== top
        },
        top,
        { timeout: 30_000 },
      )
      .catch(() => undefined)
    const moved = (await now(page)) - scrollStart
    const sincePaint = await now(page)
    for (let notch = 0; notch < 100; notch++) {
      await page.mouse.wheel(0, -600)
      await page.waitForTimeout(16)
    }
    await page.waitForTimeout(300)
    const scroll = await blocked(page, sincePaint)
    report(
      `web.real.open.${which}.scroll`,
      scroll.total,
      'ms',
      500,
      `100 notches up; first notch moved it in ${moved.toFixed(0)} ms`,
    )

    const after = await memory(cdp)
    report(`web.real.open.${which}.heap`, after.heapMb, 'MB', 150, `+${(after.heapMb - before.heapMb).toFixed(0)} MB`)
    report(`web.real.open.${which}.tab`, tabMb(), 'MB', 400, "the renderer's PSS")
    report(`web.real.open.${which}.dom`, after.nodes, 'nodes', 15_000)

    // To its very start and back to its end, as Home and End do. A page that stops answering on the way is reported
    // as that, rather than holding the run until its timeout and the specs after it.
    const jumped = await deadline(jumpToEnds(page, which), JUMP_DEADLINE_MS)
    if (jumped === undefined)
      report(
        `web.real.jump.top.${which}`,
        JUMP_DEADLINE_MS,
        'ms',
        1000,
        `the page stopped answering within ${JUMP_DEADLINE_MS / 1000} s`,
      )
  })
}

test('the Changes tab of the heaviest thread, and its largest diff', async ({ page }) => {
  test.setTimeout(10 * 60_000)
  const target = picks().heaviest
  await open(page, `/t/${target.id}`)
  await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)
  const tab = page.getByRole('tab', { name: /Changes|Files/ })
  const since = await now(page)
  await tab.click()
  const firstFile = page.locator('[data-testid="diff-file"], [data-path], details summary').first()
  await expect(firstFile).toBeVisible({ timeout: 120_000 })
  const listed = (await now(page)) - since
  const quiet = await settled(page)
  const opening = await blocked(page, since)
  const clickPaint = await worstInteraction(page, since)
  report('web.real.changes.listed', listed, 'ms', 300, `the tab's click painted in ${clickPaint.duration.toFixed(0)} ms`)
  report(
    'web.real.changes.settled',
    quiet - since,
    'ms',
    1000,
    `${opening.total.toFixed(0)} ms blocked, longest ${opening.longest.toFixed(0)} ms`,
  )
  const cdp = await cdpOf(page)
  const mem = await memory(cdp)
  report('web.real.changes.dom', mem.nodes, 'nodes', 20_000, `${mem.heapMb.toFixed(0)} MB heap`)
})

test('a thread in a folder of 191,000 files: its Changes and the large scan', async ({ page }) => {
  test.setTimeout(10 * 60_000)
  const id = await fullId(world.folder, 'look at the module')
  const from = ordinary(1)[0]!
  await open(page, `/t/${from.id}`)
  await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)
  const link = await sidebarLink(page, id)
  const timed = await switchTo(page, id, () => link.click(), false)
  // The Changes tab counts the thread's files once its stats are in.
  const tab = page.getByRole('tab', { name: /Changes|Files/ })
  await expect(tab).toContainText('201', { timeout: 120_000 })
  const counted = (await now(page)) - timed.clicked
  const since = await now(page)
  await tab.click()
  // A file's row, in the list paged by "More files" (today's) or the one drawing only the rows in view (#722).
  const files = page.getByTestId('diff-by-file')
  const rows = files.locator(':scope > ul > li, [data-index]')
  await expect(files.getByRole('button', { name: /^open / }).first()).toBeVisible({ timeout: 120_000 })
  const listed = (await now(page)) - since
  const quiet = await settled(page)
  const opening = await blocked(page, timed.clicked)
  report('web.real.folder.open', timed.drawn, 'ms', 200, timed.split)
  const stats = await page.evaluate((clicked) => {
    const asked = performance
      .getEntriesByType('resource')
      .find((entry) => entry.startTime >= clicked && entry.name.includes('/diff/stats')) as PerformanceResourceTiming | undefined
    return asked
      ? `diff/stats asked at ${(asked.startTime - clicked).toFixed(0)} ms, answered at ${(asked.responseEnd - clicked).toFixed(0)} ms, ${(asked.decodedBodySize / 1024 / 1024).toFixed(1)} MB`
      : 'no diff/stats asked'
  }, timed.clicked)
  // How many times the page asked for the stats while the first answer was still being counted.
  const statsAsked = await page.evaluate((clicked) => {
    const asked = performance
      .getEntriesByType('resource')
      .filter((entry) => entry.startTime >= clicked && entry.name.includes('/diff/stats')) as PerformanceResourceTiming[]
    const first = Math.min(...asked.map((entry) => entry.responseEnd))
    return { during: asked.filter((entry) => entry.startTime < first).length, all: asked.length }
  }, timed.clicked)
  report('web.real.folder.counted', counted, 'ms', 1000, `click to the Changes tab counting its 201,000 files; ${stats}`)
  report(
    'web.real.folder.stats_asked',
    statsAsked.during,
    'count',
    2,
    `diff/stats asked while the first was counting; ${statsAsked.all} in all by the count`,
  )
  report(
    'web.real.folder.listed',
    listed,
    'ms',
    300,
    `Changes clicked to its first rows; settled after ${(quiet - since).toFixed(0)} ms; ${opening.total.toFixed(0)} ms blocked since the click`,
  )
  // Looking through more of them: five pages of "More files", or, where the list draws only the rows in view, 40
  // wheel notches down it and the rows there drawn.
  const more = page.getByRole('button', { name: /More files/ })
  const moreAt = await now(page)
  if ((await more.count()) > 0) {
    for (let pages = 0; pages < 5 && (await more.count()) > 0; pages++) await more.click()
    const paged = await worstInteraction(page, moreAt)
    report(
      'web.real.folder.more',
      paged.duration,
      'ms',
      100,
      `worst of 5 "More files" clicks to paint; ${await rows.count()} rows listed`,
    )
  } else {
    const box = await files.boundingBox()
    await page.mouse.move((box?.x ?? 0) + (box?.width ?? 0) / 2, Math.min(600, (box?.y ?? 0) + 200))
    for (let notch = 0; notch < 40; notch++) {
      await page.mouse.wheel(0, 600)
      await page.waitForTimeout(16)
    }
    // The rows scrolled to hold their files once their page of stats is in, not a placeholder.
    const filled = await expect
      .poll(() => files.getByRole('button', { name: /^open / }).count(), { timeout: 30_000 })
      .toBeGreaterThan(0)
      .then(() => true)
      .catch(() => false)
    const drawnAt = (await now(page)) - moreAt
    const scrolling = await blocked(page, moreAt)
    const index = await files.evaluate((list) =>
      Math.max(0, ...[...list.querySelectorAll('[data-index]')].map((row) => Number((row as HTMLElement).dataset.index))),
    )
    report(
      'web.real.folder.scroll',
      scrolling.total,
      'ms',
      200,
      `blocked over 40 notches, to row ${index}; ${filled ? `its files drawn ${drawnAt.toFixed(0)} ms after the first notch` : 'its files never drawn'}; ${await rows.count()} rows in the DOM`,
    )
  }
  const card = page.getByText(/One scan took in/)
  report('web.real.folder.scan', (await card.count()) > 0 ? 0 : 1, 'count', 1, 'the large-scan notice shown (0 when it is)')
  const cdp = await cdpOf(page)
  const mem = await memory(cdp)
  report('web.real.folder.dom', mem.nodes, 'nodes', 20_000, `${mem.heapMb.toFixed(0)} MB heap, tab ${tabMb().toFixed(0)} MB`)

  // The expanded review of the same changes (/t/<id>/review), which crashed the tab on the heaviest thread at the
  // full scale (#694): its memory and DOM once it settles, or that it crashed.
  let crashed = false
  page.on('crash', () => (crashed = true))
  // A runner has 7 GB: past this the page is closed and the review reported over, rather than taking the run down.
  let peak = 0
  let stopped = false
  const reviewStarted = Date.now()
  const watch = setInterval(() => {
    peak = Math.max(peak, tabMb())
    if (peak > REVIEW_CEILING_MB && !stopped) {
      stopped = true
      void page.close()
    }
  }, 500)
  const reviewAt = await now(page)
  const expand = page.getByRole('button', { name: 'Expand the review' })
  if ((await expand.count()) > 0) await expand.click()
  else {
    const url = new URL(world.url)
    await page.goto(`${url.origin}/t/${id}/review${url.search}${url.hash}`)
  }
  await expect(page)
    .toHaveURL(/\/review/, { timeout: 60_000 })
    .catch(() => undefined)
  const reviewSettled = await settled(page, 1000, 120_000).catch(() => Number.NaN)
  clearInterval(watch)
  if (crashed || stopped || Number.isNaN(reviewSettled)) {
    const why = stopped ? `passed ${REVIEW_CEILING_MB} MB and was closed` : crashed ? 'crashed' : 'stopped answering'
    const after = ((Date.now() - reviewStarted) / 1000).toFixed(0)
    report('web.real.folder.review.tab', peak, 'MB', 400, `opening the review, the tab ${why} after ${after} s (#694)`)
    return
  }
  const reviewBlocked = await blocked(page, reviewAt)
  const reviewMem = await memory(cdp)
  report(
    'web.real.folder.review.settled',
    reviewSettled - reviewAt,
    'ms',
    1000,
    `${reviewBlocked.total.toFixed(0)} ms blocked, longest ${reviewBlocked.longest.toFixed(0)} ms`,
  )
  report('web.real.folder.review.tab', Math.max(peak, tabMb()), 'MB', 400, `at most; heap ${reviewMem.heapMb.toFixed(0)} MB`)
  report('web.real.folder.review.dom', reviewMem.nodes, 'nodes', 20_000, `${reviewMem.listeners} listeners`)
})

test('search, typed as a person types: the palette, and the Search page', async ({ page }) => {
  test.setTimeout(10 * 60_000)
  const from = ordinary(1)[0]!
  await open(page, `/t/${from.id}`)
  await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)
  // The palette searches what was said once typing pauses (ADR 0101's useSettled).
  let since = await now(page)
  await page.keyboard.press('Control+k')
  const command = page.getByRole('textbox', { name: 'command' })
  await expect(command).toBeVisible()
  const searched = page.waitForResponse((response) => response.url().includes('/api/search'), { timeout: 120_000 })
  await command.pressSequentially('frontier', { delay: 120 })
  const typedAt = await now(page)
  const typed = await worstInteraction(page, since)
  await searched
  await page.evaluate(() => new Promise(requestAnimationFrame))
  const answered = (await now(page)) - typedAt
  const typing = await blocked(page, since)
  report(
    'web.real.search.typing',
    typed.duration,
    'ms',
    100,
    `palette, worst key to paint; ${typing.total.toFixed(0)} ms blocked`,
  )
  report('web.real.search.palette', answered, 'ms', 500, 'last key to its hits drawn, 200 ms of it waiting for typing to pause')
  await page.keyboard.press('Escape')

  // The Search page, asked with Enter.
  await page.getByRole('navigation', { name: 'projects' }).getByRole('button', { name: 'Search' }).isVisible()
  const url = new URL(world.url)
  await page.goto(`${url.origin}/search${url.search}${url.hash}`)
  const box = page.getByRole('textbox', { name: 'search' })
  await expect(box).toBeVisible({ timeout: 60_000 })
  await box.fill('frontier')
  since = await now(page)
  await box.press('Enter')
  await expect(page.getByTestId('search-results')).toBeVisible({ timeout: 120_000 })
  const results = (await now(page)) - since
  const quiet = await settled(page)
  const drawing = await blocked(page, since)
  const hits = await page.getByTestId('search-results').locator('a').count()
  report(
    'web.real.search.results',
    results,
    'ms',
    500,
    `Enter to results, ${hits} links; settled after ${(quiet - since).toFixed(0)} ms, ${drawing.total.toFixed(0)} ms blocked`,
  )
})

test('a live turn streaming into a long open thread', async ({ page }) => {
  test.setTimeout(10 * 60_000)
  const { live } = world
  await open(page, `/t/${live.thread}`)
  await expect(page.getByTestId('history').getByText('reply 999: changed it')).toBeVisible({ timeout: 120_000 })
  await settled(page)
  // `silt track` prints a short id; the sidebar links the whole one.
  const base = new URL(world.url)
  const token = base.hash.replace('#token=', '')
  const listed = (await (
    await fetch(`${base.origin}/api/threads`, { headers: { Authorization: `Bearer ${token}` } })
  ).json()) as {
    id: string
    title?: string
  }[]
  const liveId = (
    listed.find((thread) => thread.id.endsWith(live.thread)) ??
    listed.find((thread) => thread.title?.includes('look at the module'))
  )?.id
  console.log(`live thread ${live.thread}: ${liveId ?? `not listed among ${listed.length}`}`)
  if (!liveId) throw new Error(`the live thread ${live.thread} isn't listed`)
  // A tool call and its result every 250 ms, each told to the daemon by its hook, as Claude Code's are.
  let round = 1000
  let streaming = true
  const env = { ...process.env, SILT_HOME: world.siltHome, CLAUDE_CONFIG_DIR: join(world.work, 'claude') }
  const stream = (async () => {
    while (streaming) {
      appendFileSync(live.transcript, liveRound(live.cwd, live.session, round).join('\n') + '\n')
      const input = JSON.stringify({
        session_id: live.session,
        hook_event_name: 'PostToolUse',
        cwd: live.cwd,
        transcript_path: live.transcript,
        tool_name: 'Read',
      })
      try {
        execFileSync(SILT, ['hook', 'PostToolUse'], { input, env, cwd: live.cwd, stdio: ['pipe', 'ignore', 'ignore'] })
      } catch {
        // A hook never fails the agent; the next one catches up.
      }
      round++
      await new Promise((resolve) => setTimeout(resolve, 250))
    }
  })()
  await page.evaluate(() => {
    const frames: number[] = []
    ;(window as unknown as { frames_: number[] }).frames_ = frames
    let last = performance.now()
    const step = (at: number) => {
      frames.push(at - last)
      last = at
      if (frames.length < 100_000) requestAnimationFrame(step)
    }
    requestAnimationFrame(step)
  })
  const since = await now(page)
  // Reading along at its end: from a round's hook answered to its reply drawn.
  const lags: number[] = []
  for (let sample = 0; sample < 5; sample++) {
    const wanted = round + 1
    await expect.poll(() => round, { timeout: 30_000 }).toBeGreaterThan(wanted)
    const written = Date.now()
    await expect(page.getByTestId('history').getByText(`reply ${wanted}: changed it`)).toBeVisible({ timeout: 30_000 })
    lags.push(Date.now() - written)
  }
  lags.sort((x, y) => x - y)
  report(
    'web.real.live.lag',
    lags[2]!,
    'ms',
    500,
    `median of 5 rounds from the hook answered to the reply drawn at the end; worst ${lags[4]}`,
  )
  // Then scrolling up through it, while it streams.
  const history = page.getByTestId('history')
  const box = await history.boundingBox()
  await page.mouse.move((box?.x ?? 0) + (box?.width ?? 0) / 2, 400)
  for (let notch = 0; notch < 60; notch++) {
    await page.mouse.wheel(0, -400)
    await page.waitForTimeout(50)
  }
  await page.waitForTimeout(2000)
  streaming = false
  await stream
  const frames = await page.evaluate(() => (window as unknown as { frames_: number[] }).frames_)
  frames.sort((x, y) => x - y)
  const p95 = frames[Math.floor(frames.length * 0.95)] ?? 0
  const dropped = frames.filter((f) => f > 50).length
  const live_ = await blocked(page, since)
  report(
    'web.real.live.frame_p95',
    p95,
    'ms',
    33,
    `${frames.length} frames, ${dropped} over 50 ms, longest ${frames.at(-1)?.toFixed(0)} ms; ${round - 1000} rounds streamed`,
  )
  report(
    'web.real.live.blocked',
    live_.total,
    'ms',
    500,
    `over ~${(((await now(page)) - since) / 1000) | 0} s, longest ${live_.longest.toFixed(0)} ms`,
  )

  // The streaming thread is open while someone switches away and back.
  const other = ordinary(1)[0]!
  // Each link is found, its project unfolded, before the timer starts at the click.
  const otherLink = await sidebarLink(page, other.id)
  const away = await switchTo(page, other.id, () => otherLink.click(), false)
  const leaving = await blocked(page, away.clicked)
  const liveLink = await sidebarLink(page, liveId)
  const back = await switchTo(page, liveId, () => liveLink.click(), false)
  report(
    'web.real.live.switch',
    Math.max(away.drawn, back.drawn),
    'ms',
    200,
    `away ${away.drawn.toFixed(0)} ms (${away.split}; ${leaving.total.toFixed(0)} ms blocked, longest ${leaving.longest.toFixed(0)} ms), back ${back.drawn.toFixed(0)} ms (${back.split})`,
  )
})

test('moving between screens, and memory over a long session of switching', async ({ page }) => {
  test.setTimeout(15 * 60_000)
  const threads = ordinary(8)
  await open(page, `/t/${threads[0]!.id}`)
  await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)
  const nav = page.getByRole('navigation', { name: 'projects' })
  const screens: [string, () => Promise<void>, () => Promise<void>][] = [
    ['inbox', () => nav.getByRole('link', { name: /Inbox/ }).click(), () => expect(page).toHaveURL(/\/inbox/)],
    [
      'threads',
      () => nav.getByRole('link', { name: 'All threads' }).click(),
      () => expect(page.getByTestId('threads').getByRole('row').nth(5)).toBeVisible(),
    ],
    ['artifacts', () => nav.getByRole('link', { name: 'Artifacts' }).click(), () => expect(page).toHaveURL(/\/artifacts/)],
    ['mrs', () => nav.getByRole('link', { name: /Merge requests/ }).click(), () => expect(page).toHaveURL(/\/mrs/)],
    ['settings', () => page.getByRole('link', { name: 'Settings' }).first().click(), () => expect(page).toHaveURL(/\/settings/)],
  ]
  for (const [name, go, shown] of screens) {
    const since = await now(page)
    await go()
    await shown()
    const at = await now(page)
    const quiet = await settled(page)
    const held = await blocked(page, since)
    const interaction = await worstInteraction(page, since)
    report(
      `web.real.screen.${name}`,
      Math.max(at - since, interaction.duration),
      'ms',
      200,
      `settled after ${(quiet - since).toFixed(0)} ms, ${held.total.toFixed(0)} ms blocked`,
    )
  }

  // A long session: threads and screens, over and over, the heap measured after a collection at each end.
  const cdp = await cdpOf(page)
  const go = async (thread: { id: string }) => (await sidebarLink(page, thread.id)).click()
  await go(threads[0]!)
  await settled(page, 500)
  const start = await memory(cdp)
  const startTab = tabMb()
  const rounds = 5
  for (let r = 0; r < rounds; r++) {
    for (const [, goScreen, shown] of screens) {
      await goScreen()
      await shown()
    }
    for (const thread of threads) {
      const link = await sidebarLink(page, thread.id)
      await switchTo(page, thread.id, () => link.click(), false)
    }
  }
  await go(threads[0]!)
  await settled(page, 500)
  const end = await memory(cdp)
  const endTab = tabMb()
  report('web.real.memory.tab', endTab, 'MB', 400, `the renderer's PSS after the session, from ${startTab.toFixed(0)} MB`)
  report('web.real.memory.tab_growth', endTab - startTab, 'MB', 50)
  report(
    'web.real.memory.growth',
    end.heapMb - start.heapMb,
    'MB',
    20,
    `${start.heapMb.toFixed(0)} → ${end.heapMb.toFixed(0)} MB over ${rounds * (threads.length + screens.length)} switches; nodes ${start.nodes} → ${end.nodes}, listeners ${start.listeners} → ${end.listeners}`,
  )
})

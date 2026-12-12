import { existsSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { type BrowserContext, type Page, expect, test } from '@playwright/test'
import { SILT, runFixture, teardown } from './fixture'
import { INSTRUMENT, blocked, now, reporter, settled, sidebarLink, switchTo } from './measure'

// The `web.hosted.*` budgets (ADR 0179): the hosted app (`/app/`) on a server holding the store shaped like real use,
// as someone on another machine opens it, at no added latency and at 50 and 100 ms round trips. Switching to work
// from another machine through it should feel as instant as the local daemon (`web.real.*`). Reported, never failed.

interface Hosted {
  url: string
  password: string
  work: string
  siltHome: string
  pidFile: string
  held: {
    picks: Record<'small' | 'typical' | 'heaviest' | 'longest' | 'starting', { id: string; deltas: number }>
    threads: { id: string; deltas: number; in_project: boolean }[]
  }
}

const BENCH = process.env.SILT_BENCH ?? join(dirname(SILT), 'silt-bench')
test.skip(!existsSync(BENCH), `needs silt-bench beside ${SILT}`)

let world: Hosted
const { report, write } = reporter('web.hosted.*', 'web-hosted')

test.beforeAll(() => {
  test.setTimeout(20 * 60_000)
  world = JSON.parse(runFixture('hosted-fixture.sh', { ...process.env, SILT })) as Hosted
})

test.afterAll(() => {
  if (!world) return
  teardown(SILT, world.work, [world.siltHome], [world.pidFile])
  write()
})

test.describe.configure({ mode: 'serial' })

/** Ordinary threads in projects, spread along how many deltas they hold. */
function ordinary(count: number) {
  const special = new Set(Object.values(world.held.picks).map((pick) => pick.id))
  const pool = world.held.threads.filter((thread) => thread.in_project && !special.has(thread.id))
  const step = Math.max(1, Math.floor(pool.length / count))
  return pool.filter((_, at) => at % step === 0).slice(0, count)
}

/** Signs in, then adds `rtt` ms to every round trip, as Chrome's DevTools throttling does. */
async function signedIn(context: BrowserContext, rtt: number): Promise<Page> {
  const page = await context.newPage()
  await page.addInitScript(INSTRUMENT)
  await page.goto(`${world.url}/login?next=%2Fapp%2F`)
  await page.getByLabel('User').fill('alice')
  await page.getByLabel('Password').fill(world.password)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await page.waitForURL(/\/app\//)
  const cdp = await context.newCDPSession(page)
  await cdp.send('Network.enable')
  await cdp.send('Network.emulateNetworkConditions', {
    offline: false,
    latency: rtt,
    downloadThroughput: -1,
    uploadThroughput: -1,
  })
  return page
}

const median = (values: number[]) => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)]!

for (const rtt of [0, 50, 100]) {
  test(`the hosted app at ${rtt} ms a round trip: loading, switching, the heaviest and the longest`, async ({ browser }) => {
    test.setTimeout(10 * 60_000)
    const name = (part: string) => `web.hosted.${rtt}ms.${part}`
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } })
    const page = await signedIn(context, rtt)
    const threads = ordinary(6)

    // A first load, from nothing cached, to the sidebar's threads.
    await page.goto(`${world.url}/app/t/${threads[0]!.id}`)
    const nav = page.getByRole('navigation', { name: 'projects' })
    await expect(nav.locator('a[href*="/t/"]').first()).toBeVisible({ timeout: 120_000 })
    const listed = await now(page)
    await expect(page.getByTestId('history').locator('[data-index]').first()).toBeVisible({ timeout: 120_000 })
    const drawn = await now(page)
    const start = await page.evaluate(
      () => (performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming).startTime,
    )
    const quiet = await settled(page)
    report(
      name('load.sidebar'),
      listed - start,
      'ms',
      1000,
      `a thread drawn at ${(drawn - start).toFixed(0)} ms, settled at ${(quiet - start).toFixed(0)} ms`,
    )

    const cold: number[] = []
    const splits: string[] = []
    for (const thread of threads.slice(1)) {
      const link = await sidebarLink(page, thread.id)
      const timed = await switchTo(page, thread.id, () => link.click())
      cold.push(timed.drawn)
      splits.push(timed.split)
    }
    const warm: number[] = []
    for (const thread of threads) {
      const link = await sidebarLink(page, thread.id)
      warm.push((await switchTo(page, thread.id, () => link.click(), false)).drawn)
    }
    report(
      name('switch.cold'),
      median(cold),
      'ms',
      200,
      `median of ${cold.length}, worst ${Math.max(...cold).toFixed(0)} ms; ${splits[0]}`,
    )
    report(name('switch.warm'), median(warm), 'ms', 100, `median of ${warm.length}, worst ${Math.max(...warm).toFixed(0)} ms`)

    for (const which of ['heaviest', 'longest'] as const) {
      const target = world.held.picks[which]
      const link = await sidebarLink(page, target.id)
      const asked = await page.evaluate(() => performance.getEntriesByType('resource').length)
      const timed = await switchTo(page, target.id, () => link.click())
      const held = await blocked(page, timed.clicked)
      const requests = await page.evaluate(
        (from) =>
          performance
            .getEntriesByType('resource')
            .slice(from)
            .filter((entry) => entry.name.includes('/api/')).length,
        asked,
      )
      report(name(`open.${which}`), timed.drawn, 'ms', 300, `${target.deltas} deltas; ${timed.split}`)
      report(
        name(`open.${which}.settled`),
        timed.settled,
        'ms',
        1000,
        `${held.total.toFixed(0)} ms blocked; ${requests} requests`,
      )
    }
    await context.close()
  })
}

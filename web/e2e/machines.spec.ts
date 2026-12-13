import { execFileSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { type Page, type Request, expect, test } from '@playwright/test'
import { SILT, runFixture, teardown } from './fixture'
import { INSTRUMENT, blocked, now, reporter, settled, sidebarLink, worstInteraction } from './measure'

// The `web.machines.*` budgets (ADR 0179): switching machines in the UI, as the desktop app does it (ADR 0136), from a
// laptop with a few threads to a desktop holding the store shaped like real use, and back. The page is given what the
// desktop app gives it (its machines, which one it shows, the other's threads); a `silt://open` link it asks for is
// done as the app does it: `silt open --no-browser` against that machine finds its UI, starting its daemon if it's
// down, and the window goes to that UI's page, the thread asked for or its start. What SSH adds isn't measured.
// Reported, never failed.

interface Machines {
  work: string
  a: { url: string; siltHome: string }
  b: { url: string; siltHome: string }
  held: { picks: Record<'small' | 'typical' | 'heaviest' | 'longest', { id: string; deltas: number }> }
}

/** How the desktop app names the two machines. */
const LAPTOP = 'native'
const DESKTOP = 'ssh:desktop'

const BENCH = process.env.SILT_BENCH ?? join(dirname(SILT), 'silt-bench')
test.skip(!existsSync(BENCH), `needs silt-bench beside ${SILT}`)

let world: Machines
const { report, write } = reporter('web.machines.*', 'web-machines')

test.beforeAll(() => {
  test.setTimeout(20 * 60_000)
  world = JSON.parse(runFixture('machines-fixture.sh', { ...process.env, SILT })) as Machines
})

test.afterAll(() => {
  if (!world) return
  teardown(SILT, world.work, [world.a.siltHome, world.b.siltHome])
  write()
})

/** A machine's UI: its origin and the token its page carries. */
function ui(url: string) {
  const parsed = new URL(url)
  return { origin: parsed.origin, token: parsed.hash.replace('#token=', ''), hash: parsed.hash }
}

async function threadsOf(url: string): Promise<{ id: string; title?: string }[]> {
  const { origin, token } = ui(url)
  return (await (await fetch(`${origin}/api/threads`, { headers: { Authorization: `Bearer ${token}` } })).json()) as {
    id: string
    title?: string
  }[]
}

/** `silt open --no-browser` against a machine, as the desktop app finds its UI: how long it took, and the URL. */
function openUi(siltHome: string): { ms: number; url: string } {
  const started = Date.now()
  const url = execFileSync(SILT, ['open', '--no-browser'], {
    encoding: 'utf8',
    env: { ...process.env, SILT_HOME: siltHome, SILT_UPDATE_CHECK: 'never' },
  }).trim()
  return { ms: Date.now() - started, url }
}

/** What one switch the page asked for took: finding the machine's UI, and when the window began to go there. */
interface Switched {
  /** The machine's UI it went to. */
  origin: string
  asked: number
  reached: number
  navigated: number
}

/** Gives a page what the desktop app's window gives it: both machines, the one it shows, the other's threads. */
async function dressAsDesktop(page: Page, listings: { a: unknown[]; b: unknown[] }) {
  const a = ui(world.a.url)
  await page.addInitScript(INSTRUMENT)
  await page.addInitScript(
    ({ aOrigin, listings, laptop, desktop }) => {
      const onLaptop = location.origin === aOrigin
      const w = window as unknown as Record<string, unknown>
      w.__siltDesktop = { key: 'bench', view: { list: 'all', mark: 'chip', markHere: false } }
      w.__siltBackends = [
        { id: laptop, label: 'This computer', kind: 'native', state: 'connected', host: 'laptop', colour: 'teal' },
        { id: desktop, label: 'desktop', kind: 'ssh', destination: 'desktop', state: 'connected', colour: 'plum' },
      ]
      w.__siltBackend = onLaptop ? laptop : desktop
      window.addEventListener('silt-open', () => ((w as { openHeard?: number }).openHeard = performance.now()), { capture: true })
      w.__siltThreads = onLaptop
        ? [{ id: desktop, state: 'ready', threads: listings.b }]
        : [{ id: laptop, state: 'ready', threads: listings.a }]
    },
    { aOrigin: a.origin, listings, laptop: LAPTOP, desktop: DESKTOP },
  )
}

/**
 * A page shown as the desktop app shows it, with both machines, listing all their threads. Each `silt://open` link it
 * asks for is done as the app does it, and noted in `switches`.
 */
async function desktopPage(page: Page, listings: { a: unknown[]; b: unknown[] }): Promise<Switched[]> {
  const a = ui(world.a.url)
  await dressAsDesktop(page, listings)
  const switches: Switched[] = []
  page.on('request', (request: Request) => {
    const link = request.url()
    if (!link.startsWith('silt://open/')) return
    const asked = Date.now()
    const query = new URL(link).searchParams
    const toLaptop = query.get('backend') === LAPTOP
    const found = openUi(toLaptop ? world.a.siltHome : world.b.siltHome)
    const target = ui(found.url)
    const thread = query.get('thread')
    const path = thread ? `/t/${thread}` : '/'
    const navigated = Date.now()
    switches.push({ origin: target.origin, asked, reached: found.ms, navigated })
    void page.goto(`${target.origin}${path}${target.hash}`).catch(() => undefined)
  })
  await page.goto(`${a.origin}/${a.hash}`)
  return switches
}

/** When, in the epoch's milliseconds, the page next draws thread `id`'s rows on `origin`, or its sidebar on `origin`. */
async function drawnOn(page: Page, origin: string, id?: string): Promise<number> {
  const deadline = Date.now() + 120_000
  // The page asks for a `silt://` link the window never goes to, then goes to the other UI: wait across both.
  await expect.poll(() => new URL(page.url()).origin, { timeout: 120_000 }).toBe(origin)
  for (;;) {
    try {
      const handle = await page.waitForFunction(
        (id) => {
          const shown = id
            ? location.pathname.includes(`/t/${id}`) && document.querySelector('[data-testid="history"] [data-index]') !== null
            : document.querySelector('nav[aria-label="projects"] a[href*="/t/"]') !== null
          return shown ? performance.timeOrigin + performance.now() : false
        },
        id,
        { timeout: Math.max(1, deadline - Date.now()), polling: 'raf' },
      )
      return (await handle.jsonValue()) as number
    } catch (error) {
      if (Date.now() > deadline || !/context|navigat|detached/i.test(String(error))) throw error
    }
  }
}

/** Where a switch's time went on the page it went to, from the click, in the epoch's milliseconds. */
async function breakdown(page: Page, clicked: number): Promise<string> {
  const at = await page.evaluate(() => {
    const nav = performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined
    return { origin: performance.timeOrigin, html: nav?.responseEnd ?? 0, dom: nav?.domContentLoadedEventEnd ?? 0 }
  })
  const from = (ms: number) => (at.origin + ms - clicked).toFixed(0)
  return `navigation at ${from(0)} ms, its HTML at ${from(at.html)}, DOMContentLoaded at ${from(at.dom)}`
}

test('switching machines: the menu, a thread on the other machine, its daemon down, and back', async ({ page }) => {
  test.setTimeout(15 * 60_000)
  const listings = { a: await threadsOf(world.a.url), b: await threadsOf(world.b.url) }
  const [a, b] = [ui(world.a.url), ui(world.b.url)]
  const switches = await desktopPage(page, listings)
  const nav = page.getByRole('navigation', { name: 'projects' })
  await expect(nav.locator('a[href*="/t/"]').first()).toBeVisible({ timeout: 120_000 })
  await settled(page)

  // Finding a machine's UI with its daemon up, as each switch does first.
  const reached = [0, 1, 2].map(() => openUi(world.b.siltHome).ms).sort((x, y) => x - y)
  report(
    'web.machines.reach',
    reached[1]!,
    'ms',
    100,
    '`silt open --no-browser` against the other machine, its daemon up; median of 3',
  )

  // The machine menu opened, and the desktop picked in it: its page's start, as the app shows another machine.
  let since = await now(page)
  await page.getByRole('button', { name: 'machine: All machines' }).click()
  const menu = page.getByRole('dialog', { name: 'Switch machine' }).or(page.locator('[aria-label="Switch machine"]'))
  await expect(menu.getByText('desktop', { exact: true }).first()).toBeVisible()
  const opened = await worstInteraction(page, since)
  report(
    'web.machines.menu',
    opened.duration,
    'ms',
    100,
    'the machine menu clicked open to its paint (0: under the 16 ms Event Timing reports)',
  )
  let clicked = Date.now()
  await menu.getByText('desktop', { exact: true }).first().click()
  let drawn = await drawnOn(page, b.origin)
  let at = switches.at(-1)!
  report(
    'web.machines.switch.menu',
    drawn - clicked,
    'ms',
    500,
    `the desktop picked to its sidebar's threads drawn; its UI found in ${at.reached} ms; ${await breakdown(page, clicked)}`,
  )
  await settled(page)

  // From the desktop's page back to a laptop thread listed in it.
  const laptopThread = listings.a[0]!.id
  let link = await sidebarLink(page, laptopThread)
  clicked = Date.now()
  await link.click()
  drawn = await drawnOn(page, a.origin, laptopThread)
  at = switches.at(-1)!
  report(
    'web.machines.switch.back',
    drawn - clicked,
    'ms',
    500,
    `to a laptop thread drawn; its UI found in ${at.reached} ms; ${await breakdown(page, clicked)}`,
  )
  await settled(page)

  // A thread on the desktop, opened from the laptop's list: a typical one, then the heaviest.
  for (const which of ['typical', 'heaviest'] as const) {
    const id = world.held.picks[which].id
    link = await sidebarLink(page, id)
    clicked = Date.now()
    await link.click()
    drawn = await drawnOn(page, b.origin, id)
    at = switches.at(-1)!
    const quiet = await settled(page)
    const held = await blocked(page, 0)
    report(
      `web.machines.switch.${which}`,
      drawn - clicked,
      'ms',
      500,
      `a ${which} desktop thread clicked on the laptop to its rows drawn there; UI found in ${at.reached} ms, settled ${(quiet + (await page.evaluate(() => performance.timeOrigin)) - clicked) | 0} ms after the click, ${held.total.toFixed(0)} ms blocked on the new page; ${await breakdown(page, clicked)}`,
    )
    link = await sidebarLink(page, laptopThread)
    await link.click()
    await drawnOn(page, a.origin, laptopThread)
    await settled(page)
  }

  // The desktop's daemon down, as after a restart: the switch starts it.
  execFileSync(SILT, ['daemon', 'stop'], { env: { ...process.env, SILT_HOME: world.b.siltHome }, stdio: 'ignore' })
  const id = world.held.picks.small.id
  link = await sidebarLink(page, id)
  const switchesBefore = switches.length
  clicked = Date.now()
  await link.click()
  // Started again, its UI may be on another port.
  await expect.poll(() => switches.length, { timeout: 120_000 }).toBeGreaterThan(switchesBefore)
  drawn = await drawnOn(page, switches.at(-1)!.origin, id)
  at = switches.at(-1)!
  report(
    'web.machines.switch.cold',
    drawn - clicked,
    'ms',
    1500,
    `a desktop thread opened with its daemon down; starting it and finding its UI took ${at.reached} ms; ${await breakdown(page, clicked)}`,
  )
})

/**
 * Both machines' pages kept loaded, as the desktop app keeps a webview for each machine shown lately (ADR 0198): a
 * `silt://open` link brings the other machine's page to the front and sends it the thread's path, with no load.
 */
async function warmPages(
  pages: { laptop: Page; desktop: Page },
  listings: { a: unknown[]; b: unknown[] },
  at: { laptop: string; desktop: string },
): Promise<{ origin: string; asked: number }[]> {
  const [a, b] = [ui(world.a.url), ui(world.b.url)]
  const switches: { origin: string; asked: number }[] = []
  for (const [page, origin, path] of [
    [pages.laptop, a, at.laptop],
    [pages.desktop, b, at.desktop],
  ] as const) {
    await dressAsDesktop(page, listings)
    page.on('request', (request: Request) => {
      const link = request.url()
      if (!link.startsWith('silt://open/')) return
      const query = new URL(link).searchParams
      const toLaptop = query.get('backend') === LAPTOP
      const target = toLaptop ? pages.laptop : pages.desktop
      const thread = query.get('thread')
      switches.push({ origin: (toLaptop ? a : b).origin, asked: Date.now() })
      void target
        .bringToFront()
        .then(() =>
          target.evaluate(
            (path) => window.dispatchEvent(new CustomEvent('silt-open', { detail: path })),
            thread ? `/t/${thread}` : '/',
          ),
        )
    })
    // Each where it was last shown: at a thread.
    await page.goto(`${origin.origin}${path}${origin.hash}`)
  }
  return switches
}

test('switching machines to a page kept warm: a thread there, and back', async ({ browser }) => {
  test.setTimeout(10 * 60_000)
  // The test before stops the desktop's daemon; started again, its UI may be on another port.
  world.a.url = openUi(world.a.siltHome).url
  world.b.url = openUi(world.b.siltHome).url
  const listings = { a: await threadsOf(world.a.url), b: await threadsOf(world.b.url) }
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 } })
  const pages = { laptop: await context.newPage(), desktop: await context.newPage() }
  const laptopThread = listings.a[0]!.id
  const desktopShown = listings.b.find((thread) => !Object.values(world.held.picks).some((pick) => pick.id === thread.id))!.id
  await warmPages(pages, listings, { laptop: `/t/${laptopThread}`, desktop: `/t/${desktopShown}` })
  for (const page of [pages.desktop, pages.laptop]) {
    await expect(page.getByRole('navigation', { name: 'projects' }).locator('a[href*="/t/"]').first()).toBeVisible({
      timeout: 120_000,
    })
    await settled(page)
  }
  await pages.laptop.bringToFront()
  const drawnIn = async (page: Page, id: string) => {
    const handle = await page.waitForFunction(
      (id) =>
        location.pathname.includes(`/t/${id}`) && document.querySelector('[data-testid="history"] [data-index]') !== null
          ? performance.timeOrigin + performance.now()
          : false,
      id,
      { timeout: 120_000, polling: 'raf' },
    )
    return (await handle.jsonValue()) as number
  }
  for (const which of ['typical', 'heaviest'] as const) {
    const id = world.held.picks[which].id
    for (const round of ['first', 'again'] as const) {
      const link = await sidebarLink(pages.laptop, id)
      const clicked = Date.now()
      await link.click()
      const drawn = await drawnIn(pages.desktop, id)
      const since = (await pages.desktop.evaluate((at) => at - performance.timeOrigin, clicked)) as number
      const held = await blocked(pages.desktop, since)
      const heardAt = (await pages.desktop.evaluate(() => (window as unknown as { openHeard?: number }).openHeard ?? 0)) as number
      const inPage = drawn - (await pages.desktop.evaluate(() => performance.timeOrigin)) - heardAt
      const split = await pages.desktop.evaluate(
        ({ since, id }) => {
          const heard = (window as unknown as { openHeard?: number }).openHeard
          const page = performance
            .getEntriesByType('resource')
            .find(
              (entry) =>
                entry.startTime >= since && entry.name.includes(`/threads/${id}`) && entry.name.includes('history?tail='),
            )
          const tasks = (window as unknown as { perf: { longTasks: { start: number; duration: number }[] } }).perf.longTasks
            .filter((task) => task.start >= since)
            .map((task) => `${(task.start - since).toFixed(0)}+${task.duration.toFixed(0)}`)
          const at = (ms: number | undefined) => (ms === undefined ? '?' : (ms - since).toFixed(0))
          return `silt-open heard at ${at(heard)} ms, first page asked at ${at(page?.startTime)}, answered at ${at((page as PerformanceResourceTiming | undefined)?.responseEnd)}; long tasks ${tasks.join(' ') || 'none'}`
        },
        { since, id },
      )
      report(
        `web.machines.warm.${which}${round === 'again' ? '.again' : ''}.page`,
        inPage,
        'ms',
        100,
        "from the desktop's page hearing the thread's path to its rows drawn: what the window's switch adds no harness to",
      )
      report(
        `web.machines.warm.${which}${round === 'again' ? '.again' : ''}`,
        drawn - clicked,
        'ms',
        200,
        `a ${which} desktop thread clicked on the laptop, to its rows drawn in the desktop's page kept loaded${round === 'again' ? ', a second time' : ''}; ${held.total.toFixed(0)} ms blocked there; ${split}`,
      )
      // Back to the laptop's page, at its other thread.
      const backTo = listings.a[1]!.id
      const back = await sidebarLink(pages.desktop, backTo)
      const left = Date.now()
      await back.click()
      const shown = await drawnIn(pages.laptop, backTo)
      if (which === 'typical' && round === 'first')
        report('web.machines.warm.back', shown - left, 'ms', 200, "to a laptop thread, the laptop's page kept loaded")
      await settled(pages.laptop, 500)
    }
  }
  await context.close()
})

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

/**
 * A page shown as the desktop app shows it, with both machines, listing all their threads. Each `silt://open` link it
 * asks for is done as the app does it, and noted in `switches`.
 */
async function desktopPage(page: Page, listings: { a: unknown[]; b: unknown[] }): Promise<Switched[]> {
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
      w.__siltThreads = onLaptop
        ? [{ id: desktop, state: 'ready', threads: listings.b }]
        : [{ id: laptop, state: 'ready', threads: listings.a }]
    },
    { aOrigin: a.origin, listings, laptop: LAPTOP, desktop: DESKTOP },
  )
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

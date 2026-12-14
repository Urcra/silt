// When a screen is ready to be shot (ADR 0039): rather than `networkidle`,
// which waits for half a second of no requests at all and runs out on a
// loaded machine (#72), what the page itself is waiting on. The live bus is a
// WebSocket, which this doesn't count, so the page does come to rest.

import { type Page, type Request, expect } from '@playwright/test'

const inFlight = new WeakMap<Page, Set<Request>>()

/** Counts `page`'s requests from now on, for [`settled`]; once per page. */
export function trackRequests(page: Page) {
  if (inFlight.has(page)) return
  const pending = new Set<Request>()
  inFlight.set(page, pending)
  page.on('request', (request) => pending.add(request))
  page.on('requestfinished', (request) => pending.delete(request))
  page.on('requestfailed', (request) => pending.delete(request))
}

/**
 * Waits until nothing `page` asked for is still on its way, its fonts are
 * loaded and it has drawn what that brought, twice over: an answer can ask
 * for more. The deadline only catches a page that never settles.
 */
export async function settled(page: Page) {
  trackRequests(page)
  const pending = inFlight.get(page) ?? new Set()
  for (let round = 0; round < 2; round++) {
    await expect.poll(() => pending.size, { timeout: 60_000, message: 'requests still on their way' }).toBe(0)
    await page.evaluate(async () => {
      await document.fonts.ready
      await new Promise((drawn) => requestAnimationFrame(() => requestAnimationFrame(drawn)))
    })
  }
}

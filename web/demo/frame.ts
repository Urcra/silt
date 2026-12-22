// What being framed in another page asks of the demo.

import { applyMode } from '../src/theme'

/** Storage for this page only: a visitor's clicks leave nothing behind, and a sandboxed frame has no storage to use. */
class Memory implements Storage {
  private readonly held = new Map<string, string>();
  [name: string]: unknown
  get length() {
    return this.held.size
  }
  clear() {
    this.held.clear()
  }
  getItem(key: string) {
    return this.held.get(key) ?? null
  }
  key(index: number) {
    return [...this.held.keys()][index] ?? null
  }
  removeItem(key: string) {
    this.held.delete(key)
  }
  setItem(key: string, value: string) {
    this.held.set(key, String(value))
  }
}

export function forgetful() {
  for (const name of ['localStorage', 'sessionStorage']) {
    Object.defineProperty(window, name, { configurable: true, value: new Memory() })
  }
}

/** The app focuses its prompt as it opens, which in a frame would scroll the page around it there. It may once used. */
export function quietFocus() {
  if (window.parent === window) return
  const { focus } = HTMLElement.prototype
  let used = false
  for (const event of ['pointerdown', 'keydown']) addEventListener(event, () => (used = true), { capture: true, once: true })
  HTMLElement.prototype.focus = function (options) {
    if (used) focus.call(this, { ...options, preventScroll: true })
  }
}

const SCROLLS = /auto|scroll/

/** `scrollIntoView` moves every page around a frame too; here it moves only what scrolls inside it. */
export function scrollInside() {
  if (window.parent === window) return
  Element.prototype.scrollIntoView = function (options) {
    const given = typeof options === 'object' ? options : { block: options === false ? ('end' as const) : ('start' as const) }
    const { block = 'start', behavior } = given
    let around = this.parentElement
    while (around && !(SCROLLS.test(getComputedStyle(around).overflowY) && around.scrollHeight > around.clientHeight))
      around = around.parentElement
    if (!around) return
    const [box, seen] = [this.getBoundingClientRect(), around.getBoundingClientRect()]
    const above = box.top - seen.top
    const below = box.bottom - seen.bottom
    const nearest = above < 0 ? above : below > 0 ? Math.min(above, below) : 0
    const top = { start: above, end: below, center: (above + below) / 2, nearest }[block]
    around.scrollBy({ top, behavior })
  }
}

/**
 * Follows the app's plain links in the page's own history: there is one page here, whatever its URL says. Links out
 * open beside the demo rather than in its place.
 */
export function keepLinksInside(go: (path: string) => void) {
  document.addEventListener('click', (event) => {
    const link = event.target instanceof Element ? event.target.closest('a') : null
    if (!link || event.defaultPrevented || link.hasAttribute('download')) return
    const [to, base] = [new URL(link.href, document.baseURI), new URL(document.baseURI)]
    if (to.origin !== base.origin) {
      link.target = '_blank'
      link.rel = 'noopener'
      return
    }
    event.preventDefault()
    const path = to.pathname.startsWith(base.pathname) ? to.pathname.slice(base.pathname.length - 1) : to.pathname
    go(path + to.search + to.hash)
  })
}

/** Follows the page around the demo: its light or dark, when it says one, and where it asks to `go`. */
export function followPage(go: (place: string) => void) {
  if (window.parent === window) return
  addEventListener('message', (event) => {
    if (event.source !== window.parent) return
    const { siltTheme, siltGo } = (event.data ?? {}) as { siltTheme?: unknown; siltGo?: unknown }
    if (siltTheme === 'light' || siltTheme === 'dark' || siltTheme === 'system') applyMode(siltTheme)
    if (typeof siltGo !== 'string') return
    go(siltGo)
    window.parent.postMessage({ siltDemo: 'went' }, '*')
  })
  window.parent.postMessage({ siltDemo: 'ready' }, '*')
}

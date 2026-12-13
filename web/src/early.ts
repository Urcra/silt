// The first screen's reads, started as the page is parsed: an entry of its own in index.html, with no imports, so it
// runs long before the app's scripts have loaded and drawn. The app takes each answer once, in its first seconds
// (`firstReads.ts`); what it never asks for is dropped.

/** An early read's answer, as the app's requests read one. */
export interface EarlyAnswer {
  ok: boolean
  data: unknown
}

export interface EarlyRead {
  answer: Promise<EarlyAnswer>
  /** Set once it's in, so the app's first render can draw from it. */
  settled?: EarlyAnswer
}

declare global {
  interface Window {
    siltEarly?: Map<string, EarlyRead>
  }
}

/** What each serving mode's first screen reads, whatever the page: the sidebar, and All threads. */
const FIRST: Record<string, string[]> = {
  daemon: [
    '/api/threads',
    '/api/projects',
    '/api/status',
    '/api/workspaces',
    '/api/inbox',
    '/api/mrs',
    '/api/asks',
    '/api/themes',
  ],
  server: ['/api/threads', '/api/projects', '/api/inbox', '/api/themes'],
}

/** A thread's page's scripts, under the app's base: vite.config.ts writes them in, as they're named once built. */
declare const THREAD_PAGE: string[]

/** How long an answer not asked for is kept: past the first screen, an answer this old is out of date. */
const KEPT_MS = 10_000

/** The answers the page carries, by the path each answers: `{}` when it carries none, or they don't read. */
function carried(): Record<string, unknown> {
  try {
    const json = document.getElementById('silt-first')?.textContent
    return json ? (JSON.parse(json) as Record<string, unknown>) : {}
  } catch {
    return {}
  }
}

/**
 * Loads a thread's page's scripts beside the app's: on a thread's URL to run at once, elsewhere only into the cache, as
 * compiling them there cost the first screen, so the first thread opened needn't wait on the network for them.
 */
function preloadThreadPage(base: string) {
  const now = window.location.pathname.startsWith(`${base}t/`)
  for (const file of THREAD_PAGE) {
    const link = document.createElement('link')
    link.rel = now ? 'modulepreload' : 'prefetch'
    link.crossOrigin = ''
    link.href = base + file
    document.head.append(link)
  }
}

function start() {
  if (document.querySelector('meta[name="silt-link"]')) return
  const base = new URL(document.baseURI).pathname
  preloadThreadPage(base)
  const servedBy = document.querySelector('meta[name="silt-served-by"]')?.getAttribute('content') ?? ''
  const paths = FIRST[servedBy]
  // A one-time code is exchanged for the token first.
  if (!paths || /code=/.test(window.location.hash)) return
  const token = window.location.hash.match(/token=([0-9a-f]+)/)?.[1] ?? sessionStorage.getItem('silt-token') ?? ''
  const reads = new Map<string, EarlyRead>()
  // The hosted server writes the answers it read for the person into the page (ADR 0202): no round trip for those.
  for (const [path, data] of Object.entries(carried())) {
    const answer = { ok: true, data }
    reads.set(path, { answer: Promise.resolve(answer), settled: answer })
  }
  // On a thread's page, its history's last page too, read again once the page listens for the thread (`firstReads.ts`).
  const thread = window.location.pathname.slice(base.length).match(/^t\/([0-9a-f]{32})(?:\/|$)/)?.[1]
  const asked = thread ? [...paths, `/api/threads/${thread}/history?tail=50`] : paths
  for (const path of asked) {
    if (reads.has(path)) continue
    const read: EarlyRead = {
      answer: fetch(base + path.slice(1), { headers: { Authorization: `Bearer ${token}`, 'X-Silt-Request': '1' } })
        .then(async (response) => ({ ok: response.ok, data: await response.json().catch(() => ({})) }))
        .catch(() => ({ ok: false, data: {} })),
    }
    void read.answer.then((answer) => (read.settled = answer))
    reads.set(path, read)
  }
  window.siltEarly = reads
  setTimeout(() => reads.clear(), KEPT_MS)
}

start()
// The first date formatter loads the locale's data, which lists then waited on; here the page waits on its scripts.
new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric' }).format(0)

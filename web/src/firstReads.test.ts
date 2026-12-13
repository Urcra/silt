import { QueryClient } from '@tanstack/react-query'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import { FIRST_PAGE } from './historyLoad'
import { keys } from './query'

const THREAD = '0123456789abcdef0123456789abcdef'

/** Runs early.ts as index.html does, on a page served by `servedBy` at `path`, and gives the URLs it read. */
async function runEarly(servedBy: string, path = '/', hash = '#token=abc123', carried = '') {
  document.head.innerHTML = `<base href="${servedBy === 'server' ? '/app/' : '/'}" /><meta name="silt-served-by" content="${servedBy}" />${carried}`
  window.history.replaceState(null, '', `${path}${hash}`)
  const asked: string[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init: RequestInit) => {
      asked.push(`${url} ${(init.headers as Record<string, string>).Authorization}`)
      return new Response(JSON.stringify({ url }), { status: url.endsWith('/inbox') ? 500 : 200 })
    }),
  )
  vi.stubGlobal('THREAD_PAGE', ['assets/thread.js'])
  vi.resetModules()
  await import('./early')
  return asked
}

beforeEach(() => {
  window.siltEarly = undefined
})

afterEach(() => {
  vi.unstubAllGlobals()
  document.head.innerHTML = ''
  window.siltEarly = undefined
})

test("a daemon's page reads its first screen as it's parsed, with the token from the link", async () => {
  const asked = await runEarly('daemon')
  expect(asked).toContain('/api/threads Bearer abc123')
  expect(asked).toContain('/api/status Bearer abc123')
  expect(asked.some((url) => url.includes('history'))).toBe(false)
})

test("the hosted app's page reads under /app/ only what its first screen shows", async () => {
  const asked = await runEarly('server', '/app/threads', '')
  expect(asked.map((line) => line.split(' ')[0]).sort()).toEqual(
    ['/app/api/inbox', '/app/api/projects', '/app/api/themes', '/app/api/threads'].sort(),
  )
})

test("a thread's page loads its scripts beside the app's, other pages fetch them, and only its history is read early", async () => {
  const asked = await runEarly('daemon', `/t/${THREAD}`)
  expect(asked.filter((url) => url.includes(THREAD))).toEqual([`/api/threads/${THREAD}/history?tail=50 Bearer abc123`])
  expect(document.head.querySelector('link[rel="modulepreload"]')?.getAttribute('href')).toBe('/assets/thread.js')
  await runEarly('daemon', '/threads')
  expect(document.head.querySelector('link[rel="prefetch"]')?.getAttribute('href')).toBe('/assets/thread.js')
})

test('nothing is read for a one-time code, a link to an artifact, or a phone on the network', async () => {
  expect(await runEarly('daemon', '/', '#code=abc')).toEqual([])
  expect(await runEarly('lan')).toEqual([])
  document.head.innerHTML = '<meta name="silt-link" content="artifact" />'
  vi.resetModules()
  await import('./early')
  expect(window.siltEarly).toBeUndefined()
})

test('each early answer is taken once; a refused one is left for the request to ask again', async () => {
  await runEarly('daemon')
  const { takeEarly } = await import('./firstReads')
  const answer = await takeEarly('/api/threads')
  expect(answer).toEqual({ ok: true, data: { url: '/api/threads' } })
  expect(takeEarly('/api/threads')).toBeUndefined()
  expect((await takeEarly('/api/inbox'))?.ok).toBe(false)
})

test('the answers in before the first render fill their queries; those still out are left to the requests', async () => {
  await runEarly('daemon')
  const { earlyAnswers, seedEarly, takeEarly } = await import('./firstReads')
  await earlyAnswers()
  const queries = new QueryClient()
  seedEarly(queries)
  expect(queries.getQueryData(keys.threads)).toEqual({ url: '/api/threads' })
  expect(queries.getQueryData(keys.inbox(false))).toBeUndefined()
  // Seeded, it isn't taken again by a request; themes, which aren't seeded, are.
  expect(takeEarly('/api/threads')).toBeUndefined()
  expect(takeEarly('/api/themes')).toBeDefined()
})

test('a request takes the early answer without fetching, and fetches again after a refusal for its error', async () => {
  await runEarly('daemon')
  const { api } = await import('./api')
  const fetched = vi.mocked(fetch)
  const before = fetched.mock.calls.length
  expect(await api.threads()).toEqual({ url: '/api/threads' })
  expect(fetched.mock.calls.length).toBe(before)
  await expect(api.inbox(false)).rejects.toThrow('request failed (500)')
  expect(fetched.mock.calls.length).toBe(before + 1)
})

test("the hosted page's carried answers are taken without reading them, and the rest are read", async () => {
  const carried = `<script type="application/json" id="silt-first">${JSON.stringify({
    '/api/threads': [{ id: 'carried' }],
    [`/api/threads/${THREAD}/history?tail=${FIRST_PAGE}`]: { entries: [] },
  })}</script>`
  const asked = await runEarly('server', `/app/t/${THREAD}`, '', carried)
  expect(asked.some((line) => line.startsWith('/app/api/threads '))).toBe(false)
  expect(asked.some((line) => line.includes('/history'))).toBe(false)
  expect(asked.some((line) => line.startsWith('/app/api/projects '))).toBe(true)
  const { earlyAnswers, seedEarly } = await import('./firstReads')
  await earlyAnswers()
  const queries = new QueryClient()
  seedEarly(queries)
  expect(queries.getQueryData(keys.threads)).toEqual([{ id: 'carried' }])
})

test('a page whose carried answers do not read reads them all', async () => {
  const asked = await runEarly('server', '/app/', '', '<script type="application/json" id="silt-first">{not json</script>')
  expect(asked.some((line) => line.startsWith('/app/api/threads '))).toBe(true)
})

test('once the socket listens, what early answers filled is read again, and those not taken are dropped', async () => {
  await runEarly('daemon')
  const { earlyAnswers, earlyUnheard, seedEarly, takeEarly } = await import('./firstReads')
  await earlyAnswers()
  const queries = new QueryClient()
  seedEarly(queries)
  const invalidated = vi.spyOn(queries, 'invalidateQueries')
  vi.useFakeTimers()
  earlyUnheard(queries)
  expect(invalidated).not.toHaveBeenCalled()
  vi.runAllTimers()
  vi.useRealTimers()
  expect(invalidated).toHaveBeenCalledWith({ queryKey: keys.threads, exact: true })
  expect(takeEarly('/api/themes')).toBeUndefined()
  invalidated.mockClear()
  earlyUnheard(queries)
  expect(invalidated).not.toHaveBeenCalled()
})

test("a thread's history read early is read again once the page listens for the thread, once it's in", async () => {
  await runEarly('daemon', `/t/${THREAD}`)
  const { historyHeard, takeEarly } = await import('./firstReads')
  const queries = new QueryClient()
  const invalidated = vi.spyOn(queries, 'invalidateQueries')
  // Heard while the read is still out: nothing is read again until the history is in.
  const stop = historyHeard(queries, THREAD)
  expect(invalidated).not.toHaveBeenCalled()
  const answer = await takeEarly(`/api/threads/${THREAD}/history?tail=50`)
  queries.setQueryData([...keys.history(THREAD), 'loaded'], answer?.data)
  expect(invalidated).toHaveBeenCalledWith({ queryKey: keys.history(THREAD) })
  stop()
  // Taken, then heard: read again at once. Heard again: nothing more.
  invalidated.mockClear()
  expect(historyHeard(queries, THREAD)).toBeTypeOf('function')
  historyHeard(queries, THREAD)
  expect(invalidated).not.toHaveBeenCalled()
})

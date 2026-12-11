import { renderHook } from '@testing-library/react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import type { ClientEvent } from './api'
import {
  AT_MOST_A_POST,
  MESSAGE_KEPT,
  SEND_EVERY_MS,
  STACK_KEPT,
  forget,
  navigated,
  startPageLog,
  tell,
  useShown,
} from './pageLog'

let posts: { events: ClientEvent[]; init: RequestInit }[]

beforeEach(() => {
  vi.useFakeTimers()
  forget()
  posts = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init: RequestInit) => {
      expect(url).toMatch(/\/api\/client-log$/)
      posts.push({ events: (JSON.parse(String(init.body)) as { events: ClientEvent[] }).events, init })
      return new Response(null, { status: 204 })
    }),
  )
})

afterEach(() => {
  forget()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  document.head.innerHTML = ''
})

const shown = (ms: number): ClientEvent => ({ kind: 'shown', view: 'thread', ms, thread: 't1' })

test('events wait and go together, at most once every few seconds', () => {
  tell(shown(10))
  tell(shown(20))
  vi.advanceTimersByTime(SEND_EVERY_MS - 1)
  expect(posts).toHaveLength(0)
  vi.advanceTimersByTime(1)
  expect(posts.map((post) => post.events)).toEqual([[shown(10), shown(20)]])
  expect(posts[0].init.method).toBe('POST')
  expect(posts[0].init.keepalive).toBe(false)
  expect(new Headers(posts[0].init.headers).get('X-Silt-Request')).toBe('1')

  tell(shown(30))
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts).toHaveLength(2)
})

test('a post carries at most twenty events; the rest go with the next', () => {
  for (let at = 0; at < 25; at += 1) tell(shown(at))
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts.map((post) => post.events.length)).toEqual([AT_MOST_A_POST])
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts.map((post) => post.events.length)).toEqual([AT_MOST_A_POST, 5])
  vi.advanceTimersByTime(SEND_EVERY_MS * 3)
  expect(posts).toHaveLength(2)
})

test("an error's message and stack are cut before they're sent", () => {
  tell({ kind: 'error', message: 'm'.repeat(MESSAGE_KEPT + 100), source: null, stack: 's'.repeat(STACK_KEPT + 100) })
  vi.advanceTimersByTime(SEND_EVERY_MS)
  const [sent] = posts[0].events
  expect(sent.kind === 'error' && [sent.message.length, sent.stack?.length]).toEqual([MESSAGE_KEPT + 1, STACK_KEPT + 1])
  expect(sent.kind === 'error' && sent.message.endsWith('…')).toBe(true)
})

test('the hosted app tells nothing', () => {
  const meta = document.createElement('meta')
  meta.name = 'silt-served-by'
  meta.content = 'server'
  document.head.appendChild(meta)
  tell(shown(10))
  tell({ kind: 'reconnected', ms: 3000 })
  vi.advanceTimersByTime(SEND_EVERY_MS * 2)
  expect(posts).toHaveLength(0)
})

test("a daemon that can't be reached breaks nothing", async () => {
  vi.stubGlobal(
    'fetch',
    vi.fn(() => {
      throw new TypeError('no network')
    }),
  )
  tell(shown(10))
  expect(() => vi.advanceTimersByTime(SEND_EVERY_MS)).not.toThrow()
  vi.stubGlobal(
    'fetch',
    vi.fn(() => Promise.reject(new TypeError('Failed to fetch'))),
  )
  tell(shown(10))
  expect(() => vi.advanceTimersByTime(SEND_EVERY_MS)).not.toThrow()
  await vi.runAllTimersAsync()
})

test("the page's uncaught errors are told, and what waits goes as the page leaves", () => {
  startPageLog()
  const error = new Error('boom')
  window.dispatchEvent(
    new ErrorEvent('error', {
      message: 'Uncaught Error: boom',
      filename: 'http://localhost/assets/index-abc.js',
      lineno: 12,
      error,
    }),
  )
  const rejection = new Event('unhandledrejection') as Event & { reason: unknown }
  rejection.reason = new Error('refused')
  window.dispatchEvent(rejection)
  expect(posts).toHaveLength(0)
  window.dispatchEvent(new Event('pagehide'))
  expect(posts).toHaveLength(1)
  expect(posts[0].init.keepalive).toBe(true)
  expect(posts[0].events).toEqual([
    { kind: 'error', message: 'Uncaught Error: boom', source: '/assets/index-abc.js:12', stack: error.stack },
    { kind: 'error', message: 'refused', source: null, stack: expect.any(String) },
  ])
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts).toHaveLength(1)
})

test('a view is told once, when it first shows', () => {
  let now = 1000
  vi.spyOn(performance, 'now').mockImplementation(() => now)
  const { rerender } = renderHook(({ ready }) => useShown('changes', 't1', ready), { initialProps: { ready: false } })
  now = 1250
  rerender({ ready: false })
  now = 1400
  rerender({ ready: true })
  now = 2000
  rerender({ ready: true })
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts.map((post) => post.events)).toEqual([[{ kind: 'shown', view: 'changes', ms: 400, thread: 't1' }]])
})

test('a view timed from its navigation is told once a navigation, however often it mounts', () => {
  let now = 5000
  vi.spyOn(performance, 'now').mockImplementation(() => now)
  navigated()
  now = 5300
  const open = () => renderHook(() => useShown('thread', 't2', true, true)).unmount()
  open()
  now = 5400
  open()
  now = 9000
  navigated()
  now = 9050
  open()
  vi.advanceTimersByTime(SEND_EVERY_MS)
  expect(posts.flatMap((post) => post.events)).toEqual([
    // The first navigation is the page's load, so its view is timed from the page's start.
    { kind: 'shown', view: 'thread', ms: 5300, thread: 't2' },
    { kind: 'shown', view: 'thread', ms: 50, thread: 't2' },
  ])
})

import { QueryClient, QueryClientProvider, QueryObserver } from '@tanstack/react-query'
import { renderHook } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, test, vi } from 'vitest'
import type { BusEvent } from './api'
import {
  ASLEEP_MS,
  Bus,
  HOSTED_KEPT,
  HOSTED_REFRESH_MS,
  HOSTED_RETRY_MS,
  QUIET_MS,
  bus,
  readAgain,
  Refetcher,
  useTopic,
  WARM,
  Warm,
} from './bus'
import { historyKey } from './historyLoad'
import { SEND_EVERY_MS, forget } from './pageLog'

test('a change announced while its fetch is under way is fetched once that fetch ends', async () => {
  const queries = new QueryClient()
  let stored = 'before'
  const pending: (() => void)[] = []
  const queryFn = vi.fn(() => {
    const read = stored
    return new Promise<string>((resolve) => pending.push(() => resolve(read)))
  })
  const observer = new QueryObserver(queries, { queryKey: ['thread', 't', 'history'], queryFn })
  const unsubscribe = observer.subscribe(() => {})
  const refetcher = new Refetcher(queries)
  const stop = refetcher.start()
  const answer = async () => {
    await vi.waitFor(() => expect(pending.length).toBeGreaterThan(0))
    pending.shift()!()
  }
  await answer()
  await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('before'))

  refetcher.refetch(['thread', 't'])
  await vi.waitFor(() => expect(queryFn).toHaveBeenCalledTimes(2))
  stored = 'after'
  refetcher.refetch(['thread', 't'])
  expect(queryFn).toHaveBeenCalledTimes(2)
  await answer()
  await answer()
  await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('after'))
  expect(queryFn).toHaveBeenCalledTimes(3)

  stop()
  unsubscribe()
})

test('a burst of changes to the thread list fetches it at once, then at most once a second', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })
  const queries = new QueryClient()
  const list = vi.fn(() => Promise.resolve('list'))
  const history = vi.fn(() => Promise.resolve('history'))
  const unsubscribe = [
    new QueryObserver(queries, { queryKey: ['threads'], queryFn: list }).subscribe(() => {}),
    new QueryObserver(queries, { queryKey: ['thread', 't', 'history'], queryFn: history }).subscribe(() => {}),
  ]
  const refetcher = new Refetcher(queries)
  const stop = refetcher.start()
  await vi.advanceTimersByTimeAsync(0)
  expect(list).toHaveBeenCalledTimes(1)

  refetcher.refetch(['threads'])
  await vi.advanceTimersByTimeAsync(0)
  expect(list).toHaveBeenCalledTimes(2)
  for (let i = 0; i < 20; i += 1) {
    refetcher.refetch(['threads'])
    refetcher.refetch(['thread', 't'])
    await vi.advanceTimersByTimeAsync(40)
  }
  expect(list).toHaveBeenCalledTimes(2)
  // A thread's own changes aren't held back.
  expect(history.mock.calls.length).toBeGreaterThan(10)
  await vi.advanceTimersByTimeAsync(200)
  expect(list).toHaveBeenCalledTimes(3)
  await vi.advanceTimersByTimeAsync(2000)
  expect(list).toHaveBeenCalledTimes(3)

  stop()
  for (const stopObserving of unsubscribe) stopObserving()
  vi.useRealTimers()
})

test('a read that never ends is given up and read again once the page comes back', async () => {
  const queries = new QueryClient()
  let calls = 0
  const queryFn = vi.fn(({ signal }: { signal: AbortSignal }) => {
    calls += 1
    if (calls === 1) return Promise.resolve('before')
    // A read sent as the phone slept: it waits on a connection that's gone, and only its signal ends it.
    if (calls === 2) return new Promise<string>((_, reject) => signal.addEventListener('abort', () => reject(signal.reason)))
    return Promise.resolve('after')
  })
  const observer = new QueryObserver(queries, { queryKey: ['thread', 't', 'history'], queryFn })
  const unsubscribe = observer.subscribe(() => {})
  const refetcher = new Refetcher(queries)
  const stop = refetcher.start()
  await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('before'))

  refetcher.refetch(['thread', 't'])
  await vi.waitFor(() => expect(queryFn).toHaveBeenCalledTimes(2))
  refetcher.refetch(['thread', 't'])
  expect(queryFn).toHaveBeenCalledTimes(2)

  await readAgain(queries)
  await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('after'))
  expect(observer.getCurrentResult().error).toBeNull()

  stop()
  unsubscribe()
})

test('a history not shown is read on as its thread changes, when asked for where kept too', async () => {
  const queries = new QueryClient()
  let stored = 'before'
  const queryFn = vi.fn(() => Promise.resolve(stored))
  const observer = new QueryObserver(queries, { queryKey: historyKey('t'), queryFn, gcTime: Infinity })
  const unsubscribe = observer.subscribe(() => {})
  await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('before'))
  unsubscribe()
  const refetcher = new Refetcher(queries)
  const stop = refetcher.start()

  stored = 'after'
  refetcher.refetch(['thread', 't'])
  await Promise.resolve()
  expect(queryFn).toHaveBeenCalledTimes(1)
  refetcher.refetch(historyKey('t'), 'all')
  await vi.waitFor(() => expect(queries.getQueryData(historyKey('t'))).toBe('after'))

  stop()
})

test('threads left lately are kept current, and one let go of is dropped rather than shown as it was', async () => {
  vi.useFakeTimers()
  const queries = new QueryClient()
  const subscribed = new Map<string, number>()
  const warm = new Warm({
    subscribe: (topic: string) => {
      subscribed.set(topic, (subscribed.get(topic) ?? 0) + 1)
      return () => subscribed.set(topic, subscribed.get(topic)! - 1)
    },
  })
  const threads = Array.from({ length: WARM + 1 }, (_, at) => `t${at}`)
  for (const thread of threads) {
    queries.setQueryData(historyKey(thread), thread)
    warm.left(thread, queries)
  }
  expect(warm.threads()).toEqual(threads.slice(1))
  expect(subscribed.get('thread:t0')).toBe(0)
  expect(queries.getQueryData(historyKey('t0'))).toBeUndefined()
  expect(queries.getQueryData(historyKey('t1'))).toBe('t1')

  warm.shown('t1')
  expect(warm.has('t1')).toBe(false)
  expect(subscribed.get('thread:t1')).toBe(1)
  vi.runAllTimers()
  expect(subscribed.get('thread:t1')).toBe(0)
  warm.left('t1', queries)
  expect(warm.threads().at(-1)).toBe('t1')
  vi.useRealTimers()
})

test('a hosted page keeps the last few histories it showed as they were, reading none of them on', () => {
  const meta = document.createElement('meta')
  meta.name = 'silt-served-by'
  meta.content = 'server'
  document.head.append(meta)
  try {
    const queries = new QueryClient()
    const subscribe = vi.fn(() => () => {})
    const warm = new Warm({ subscribe })
    const threads = Array.from({ length: HOSTED_KEPT + 1 }, (_, at) => `t${at}`)
    for (const thread of threads) {
      queries.setQueryData(historyKey(thread), thread)
      warm.left(thread, queries)
    }
    expect(queries.getQueryData(historyKey('t0'))).toBeUndefined()
    for (const thread of threads.slice(1)) expect(queries.getQueryData(historyKey(thread))).toBe(thread)
    expect(warm.threads()).toEqual([])
    expect(subscribe).not.toHaveBeenCalled()
    // Gone back to and left again, it's the latest: the next one let go of is the one left before it.
    warm.left('t1', queries)
    queries.setQueryData(historyKey('new'), 'new')
    warm.left('new', queries)
    expect(queries.getQueryData(historyKey('t1'))).toBe('t1')
    expect(queries.getQueryData(historyKey('t2'))).toBeUndefined()
  } finally {
    meta.remove()
  }
})

/** A stand-in for the browser's WebSocket: every one opened, each opening, speaking or closing when the test says. */
class FakeSocket {
  static CONNECTING = 0
  static OPEN = 1
  static opened: FakeSocket[] = []
  readyState = FakeSocket.CONNECTING
  sent: string[] = []
  closed = false
  onopen: (() => void) | null = null
  onmessage: ((message: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  constructor() {
    FakeSocket.opened.push(this)
  }
  send(text: string) {
    this.sent.push(text)
  }
  close() {
    this.closed = true
  }
  open() {
    this.readyState = FakeSocket.OPEN
    this.onopen?.()
  }
  hear(heard: unknown) {
    this.onmessage?.({ data: JSON.stringify(heard) })
  }
}

describe("a hosted page's socket (ADR 0203)", () => {
  let meta: HTMLMetaElement
  beforeEach(() => {
    FakeSocket.opened = []
    vi.useFakeTimers()
    vi.stubGlobal('WebSocket', FakeSocket)
    meta = document.createElement('meta')
    meta.name = 'silt-served-by'
    meta.content = 'server'
    document.head.append(meta)
  })
  afterEach(() => {
    meta.remove()
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it('reads everything again every few seconds only while its socket is down', () => {
    const bus = new Bus()
    const heard: BusEvent[] = []
    bus.listen((event) => heard.push(event))
    expect(FakeSocket.opened).toHaveLength(1)
    vi.advanceTimersByTime(HOSTED_REFRESH_MS)
    expect(heard.filter((event) => event.event === 'lagged')).toHaveLength(1)
    FakeSocket.opened[0].open()
    heard.length = 0
    vi.advanceTimersByTime(HOSTED_REFRESH_MS * 3)
    expect(heard).toEqual([])
    FakeSocket.opened[0].hear({ event: 'thread', thread: 't', deltas: 0 })
    expect(heard).toEqual([{ event: 'thread', thread: 't', deltas: 0 }])
    FakeSocket.opened[0].onclose?.()
    vi.advanceTimersByTime(HOSTED_REFRESH_MS)
    expect(heard.some((event) => event.event === 'lagged')).toBe(true)
  })

  it('tries again only now and then on a server that never answers it, which it keeps reading meanwhile', () => {
    const bus = new Bus()
    bus.listen(() => {})
    FakeSocket.opened[0].onclose?.()
    vi.advanceTimersByTime(HOSTED_RETRY_MS - 1)
    expect(FakeSocket.opened).toHaveLength(1)
    vi.advanceTimersByTime(1)
    expect(FakeSocket.opened).toHaveLength(2)
  })
})

describe("the bus's socket", () => {
  let heard: BusEvent[]
  let resumed: number
  let bus: Bus
  beforeEach(() => {
    FakeSocket.opened = []
    vi.useFakeTimers()
    vi.stubGlobal('WebSocket', FakeSocket)
    heard = []
    resumed = 0
    bus = new Bus()
    bus.listen((event) => heard.push(event))
    bus.onResume(() => (resumed += 1))
    FakeSocket.opened[0].open()
  })
  afterEach(() => {
    vi.useRealTimers()
    vi.unstubAllGlobals()
  })

  it('is given up once quiet past the beat, and the page reads again once another opens', () => {
    vi.advanceTimersByTime(QUIET_MS + 5000)
    expect(FakeSocket.opened[0].closed).toBe(true)
    expect(bus.connected()).toBe(false)
    vi.advanceTimersByTime(1000)
    expect(FakeSocket.opened).toHaveLength(2)
    expect(resumed).toBe(0)
    FakeSocket.opened[1].open()
    expect(resumed).toBe(1)
    expect(heard).toEqual([{ event: 'lagged' }])
  })

  it('stays open while it beats, and the beats go no further', () => {
    for (let beat = 0; beat < 6; beat += 1) {
      vi.advanceTimersByTime(10_000)
      FakeSocket.opened[0].hear({ event: 'beat' })
    }
    expect(FakeSocket.opened).toHaveLength(1)
    expect(FakeSocket.opened[0].closed).toBe(false)
    expect(heard).toEqual([])
  })

  it('reads again when shown after sleeping, not after a glance away', () => {
    bus.shown(false)
    vi.advanceTimersByTime(ASLEEP_MS - 1000)
    FakeSocket.opened[0].hear({ event: 'beat' })
    bus.shown(true)
    expect(resumed).toBe(0)

    bus.shown(false)
    vi.advanceTimersByTime(ASLEEP_MS + 1000)
    FakeSocket.opened[0].hear({ event: 'beat' })
    bus.shown(true)
    expect(resumed).toBe(1)
    expect(heard).toEqual([{ event: 'lagged' }])
  })

  it("tells the daemon's log how long it was down once it opens again", () => {
    forget()
    const told: unknown[] = []
    vi.stubGlobal(
      'fetch',
      vi.fn(async (_url: string, init: RequestInit) => {
        told.push(...(JSON.parse(String(init.body)) as { events: unknown[] }).events)
        return new Response(null, { status: 204 })
      }),
    )
    FakeSocket.opened[0].onclose?.()
    vi.advanceTimersByTime(1000)
    // The next try fails too: the time down runs from the first socket's end.
    FakeSocket.opened[1].onclose?.()
    vi.advanceTimersByTime(1000)
    vi.advanceTimersByTime(500)
    FakeSocket.opened[2].open()
    vi.advanceTimersByTime(SEND_EVERY_MS)
    expect(told).toEqual([{ kind: 'reconnected', ms: 2500 }])
  })

  it('woken with a socket that died as it slept, opens another first', () => {
    bus.shown(false)
    // Timers don't run while a phone sleeps; the clock does.
    vi.setSystemTime(Date.now() + 10 * 60_000)
    bus.shown(true)
    expect(FakeSocket.opened[0].closed).toBe(true)
    expect(resumed).toBe(0)
    vi.advanceTimersByTime(1000)
    FakeSocket.opened[1].open()
    expect(resumed).toBe(1)
  })
})

describe('a view subscribing to its topic', () => {
  const view = (queries: QueryClient, topic: string) => {
    const wrapper = ({ children }: { children: ReactNode }) => (
      <QueryClientProvider client={queries}>{children}</QueryClientProvider>
    )
    return renderHook(() => useTopic(topic), { wrapper })
  }

  it('reads again what it read before, but not a topic held all along', async () => {
    const queries = new QueryClient()
    const queryFn = vi.fn(() => Promise.resolve('read'))
    const observer = new QueryObserver(queries, { queryKey: ['thread', 'held', 'turns'], queryFn, staleTime: Infinity })
    const unsubscribe = observer.subscribe(() => {})
    await vi.waitFor(() => expect(queryFn).toHaveBeenCalledTimes(1))
    const warm = bus.subscribe('thread:held')
    const shown = view(queries, 'thread:held')
    await new Promise((settle) => setTimeout(settle, 20))
    expect(queryFn).toHaveBeenCalledTimes(1)
    shown.unmount()
    warm()
    const again = view(queries, 'thread:held')
    await vi.waitFor(() => expect(queryFn).toHaveBeenCalledTimes(2))
    again.unmount()
    unsubscribe()
  })

  it('leaves a read under way to answer rather than starting it over', async () => {
    const queries = new QueryClient()
    const pending: (() => void)[] = []
    const queryFn = vi.fn(() => new Promise<string>((resolve) => pending.push(() => resolve('read'))))
    const observer = new QueryObserver(queries, { queryKey: ['thread', 'new', 'live'], queryFn })
    const unsubscribe = observer.subscribe(() => {})
    await vi.waitFor(() => expect(queryFn).toHaveBeenCalledTimes(1))
    const shown = view(queries, 'thread:new')
    await new Promise((settle) => setTimeout(settle, 20))
    expect(queryFn).toHaveBeenCalledTimes(1)
    pending.shift()!()
    await vi.waitFor(() => expect(observer.getCurrentResult().data).toBe('read'))
    expect(queryFn).toHaveBeenCalledTimes(1)
    shown.unmount()
    unsubscribe()
  })
})

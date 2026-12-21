// The browser's event bus (ADR 0021): one WebSocket per tab to the daemon,
// subscribed to the topics the mounted views need. Events say what changed;
// the views' queries fetch it again.

import { type QueryClient, useQueryClient } from '@tanstack/react-query'
import { useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { abortReads, token, type BusEvent } from './api'
import { earlyUnheard } from './firstReads'
import { historyKey } from './historyLoad'
import { letGo } from './opened'
import { tell } from './pageLog'
import { keys, queryClient } from './query'
import { apiUrl, hosted } from './served'

const RECONNECT_MS = 1000
/** How often a hosted page reads everything again while its server's event socket is down. */
export const HOSTED_REFRESH_MS = 3000
/** How long a hosted page waits to try a socket again when it has never opened, as on a server without one. */
export const HOSTED_RETRY_MS = 30_000
/** How long an open socket may say nothing before it counts as dead; the daemon beats every 10 s. */
export const QUIET_MS = 25_000
/** How often the socket's quiet is checked. */
const CHECK_MS = 5000
/** How long the page may be hidden before what it was reading is read again as it shows. */
export const ASLEEP_MS = 5000

type Listener = (event: BusEvent) => void

/**
 * One socket per tab to the daemon. A phone that sleeps or changes networks can leave it open to a peer long gone,
 * hearing nothing and never closing, so it is given up once quiet for longer than the daemon's beat allows.
 */
export class Bus {
  private socket: WebSocket | null = null
  private topics = new Map<string, number>()
  private listeners = new Set<Listener>()
  private retry: ReturnType<typeof setTimeout> | null = null
  /** The socket closed, or never opened, and hasn't opened since: not before the first try ends. */
  private lost = false
  private watchers = new Set<() => void>()
  private resumers = new Set<() => void>()
  /** When the open socket last said anything. */
  private heardAt = 0
  /** Whether any socket opened yet, so the next to open follows a lost one. */
  private openedOnce = false
  /** When the socket last went, while it hasn't opened again. */
  private lostAt: number | null = null
  private hiddenAt: number | null = null
  private checking: ReturnType<typeof setInterval> | null = null
  /** A hosted page's reading everything again, while its server's socket is down (ADR 0203). */
  private polling: ReturnType<typeof setInterval> | null = null

  /** Whether the page hears the daemon, or hasn't yet found it doesn't; hosted pages, which poll without one, count as
   * connected. */
  connected = (): boolean => !this.lost || hosted()

  /** Hears the socket open and close, until the returned function is called. */
  watch = (watcher: () => void): (() => void) => {
    this.watchers.add(watcher)
    return () => this.watchers.delete(watcher)
  }

  /**
   * Hears the page come back, woken or with its socket open again after losing it, until the returned function is
   * called: what it was reading then may wait on a dead connection, and what changed meanwhile went unheard.
   * Listeners then hear `lagged`.
   */
  onResume(resumer: () => void): () => void {
    this.resumers.add(resumer)
    return () => this.resumers.delete(resumer)
  }

  private setOpen(open: boolean) {
    this.lost = !open
    for (const watcher of this.watchers) watcher()
  }

  private resume() {
    for (const resumer of this.resumers) resumer()
    for (const listener of this.listeners) listener({ event: 'lagged' })
  }

  /** Hears every event, until the returned function is called. */
  listen(listener: Listener): () => void {
    this.listeners.add(listener)
    this.connect()
    return () => this.listeners.delete(listener)
  }

  /** Whether something subscribes to `topic` already, so what it covers has been kept current. */
  holds(topic: string): boolean {
    return this.topics.has(topic)
  }

  /** Subscribes to `topic` until the returned function is called. */
  subscribe(topic: string): () => void {
    const count = this.topics.get(topic) ?? 0
    this.topics.set(topic, count + 1)
    if (count === 0) this.send({ subscribe: [topic] })
    this.connect()
    return () => {
      const left = (this.topics.get(topic) ?? 1) - 1
      if (left > 0) {
        this.topics.set(topic, left)
        return
      }
      this.topics.delete(topic)
      this.send({ unsubscribe: [topic] })
    }
  }

  private send(message: { subscribe?: string[]; unsubscribe?: string[] }) {
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(message))
  }

  /** Gives up an open socket that has said nothing for too long; answers whether it did. */
  check(): boolean {
    const socket = this.socket
    if (!socket || socket.readyState !== WebSocket.OPEN || Date.now() - this.heardAt <= QUIET_MS) return false
    socket.onopen = socket.onmessage = socket.onclose = null
    socket.close()
    this.closed()
    return true
  }

  /** The page was hidden or shown. */
  shown(visible: boolean) {
    if (!visible) {
      this.hiddenAt ??= Date.now()
      return
    }
    const hiddenAt = this.hiddenAt
    this.hiddenAt = null
    // A socket given up opens again, and resumes then.
    if (this.check()) return
    if (hiddenAt !== null && Date.now() - hiddenAt > ASLEEP_MS) this.resume()
  }

  /** The network came back: connections opened before may be dead. */
  online() {
    if (!this.check()) this.resume()
  }

  private watchPage() {
    if (this.checking || typeof document === 'undefined') return
    this.checking = setInterval(() => this.check(), CHECK_MS)
    document.addEventListener('visibilitychange', () => this.shown(document.visibilityState === 'visible'))
    window.addEventListener('online', () => this.online())
  }

  private closed() {
    if (this.openedOnce) this.lostAt ??= Date.now()
    this.socket = null
    this.setOpen(false)
    this.poll(true)
    this.retry = setTimeout(
      () => {
        this.retry = null
        this.connect()
      },
      hosted() && !this.openedOnce ? HOSTED_RETRY_MS : RECONNECT_MS,
    )
  }

  /** On a hosted page, reads everything shown again every few seconds while no socket says what changed. */
  private poll(on: boolean) {
    if (!on || !hosted()) {
      if (this.polling) clearInterval(this.polling)
      this.polling = null
      return
    }
    this.polling ??= setInterval(() => {
      for (const listener of this.listeners) listener({ event: 'lagged' })
    }, HOSTED_REFRESH_MS)
  }

  private connect() {
    // A retry may fire after the page went, as when a test's DOM is torn down.
    if (typeof window === 'undefined') return
    this.watchPage()
    // A hosted page's server tells it what changed as a daemon does (ADR 0203); until its socket opens, or when it
    // can't, everything shown is read again every few seconds instead.
    if (!this.socket) this.poll(true)
    if (this.socket || this.retry || typeof WebSocket === 'undefined') return
    const scheme = window.location.protocol === 'https:' ? 'wss' : 'ws'
    const socket = new WebSocket(`${scheme}://${window.location.host}${apiUrl('/api/events')}?token=${token()}`)
    this.socket = socket
    socket.onopen = () => {
      this.heardAt = Date.now()
      this.poll(false)
      this.setOpen(true)
      this.send({ subscribe: [...this.topics.keys()] })
      // Whatever happened while no socket was open went unheard, as did what changed since the page's early reads.
      if (this.openedOnce) this.resume()
      else earlyUnheard(queryClient)
      this.openedOnce = true
      if (this.lostAt !== null) tell({ kind: 'reconnected', ms: Date.now() - this.lostAt })
      this.lostAt = null
    }
    socket.onmessage = (message: MessageEvent<string>) => {
      this.heardAt = Date.now()
      const event = JSON.parse(message.data) as BusEvent
      if (event.event === 'beat') return
      for (const listener of this.listeners) listener(event)
    }
    socket.onclose = () => this.closed()
  }
}

export const bus = new Bus()

/** Whether the page hears the daemon's events now. */
export function useBusConnected(): boolean {
  return useSyncExternalStore(bus.watch, bus.connected)
}

/** How many threads left lately are kept current; the daemon keeps 16 histories as they are. */
export const WARM = 8

/** How many threads left lately a hosted page keeps the histories of, as many as a daemon's page keeps warm, not read
 * on while away. */
export const HOSTED_KEPT = WARM

/**
 * The threads left lately, their topics kept subscribed and their histories read on as they change while not shown
 * (ADR 0127). Going back to one shows it as it is, at once. One let go of has its history dropped too, rather than
 * kept to be shown as it was when left.
 */
export class Warm {
  private readonly kept = new Map<string, () => void>()
  /** On a hosted page, the threads left lately whose histories are kept as they were, the latest first. */
  private lately: string[] = []
  private readonly bus: Pick<Bus, 'subscribe'>

  constructor(on: Pick<Bus, 'subscribe'>) {
    this.bus = on
  }

  /** The thread was left: kept current from now on, the least lately left of too many let go of. */
  left(thread: string, queries: QueryClient) {
    // A server has no event socket: kept histories would be read again whole every few seconds. The last few shown
    // are kept as they were instead, to draw at once when gone back to and read again behind that (#724).
    if (hosted()) {
      this.lately = [thread, ...this.lately.filter((held) => held !== thread)]
      for (const old of this.lately.splice(HOSTED_KEPT)) queries.removeQueries({ queryKey: historyKey(old), exact: true })
      return
    }
    this.kept.get(thread)?.()
    this.kept.delete(thread)
    this.kept.set(thread, this.bus.subscribe(`thread:${thread}`))
    for (const [oldest, unsubscribe] of this.kept) {
      if (this.kept.size <= WARM) break
      unsubscribe()
      this.kept.delete(oldest)
      queries.removeQueries({ queryKey: historyKey(oldest), exact: true })
    }
  }

  /** The thread is shown again, its page subscribed: the page keeps it current now. */
  shown(thread: string) {
    const unsubscribe = this.kept.get(thread)
    if (!unsubscribe) return
    this.kept.delete(thread)
    // After the page's own subscription, so no event goes unheard in between.
    setTimeout(unsubscribe, 0)
  }

  has(thread: string): boolean {
    return this.kept.has(thread)
  }

  threads(): string[] {
    return [...this.kept.keys()]
  }
}

export const warm = new Warm(bus)

/**
 * Keeps `thread` current while shown, and among the threads kept warm once left. Called before the page's own
 * `useTopic`, whose subscription is let go of after this one's is taken.
 */
export function useWarm(thread: string | null) {
  const queries = useQueryClient()
  useEffect(() => {
    if (!thread) return undefined
    warm.shown(thread)
    return () => warm.left(thread, queries)
  }, [thread, queries])
}

/** Subscribes to `topic` while the calling component is mounted. */
export function useTopic(topic: string | null) {
  const queries = useQueryClient()
  useEffect(() => {
    if (!topic) return undefined
    const held = bus.holds(topic)
    const unsubscribe = bus.subscribe(topic)
    // A view subscribes once it has what it shows, so whatever changed in between was announced to no one: fetch it
    // again. Not when the topic was held all along, as a thread kept warm or the sidebar's threads are, and not a read
    // still under way, which answers after the subscription.
    if (!held) {
      for (const queryKey of topicKeys(topic)) {
        void queries.invalidateQueries(
          { queryKey, predicate: (query) => query.state.fetchStatus !== 'fetching' },
          { cancelRefetch: false },
        )
      }
    }
    return unsubscribe
  }, [topic, queries])
}

/** What an event on `topic` fetches again. */
function topicKeys(topic: string): readonly (readonly string[])[] {
  if (topic.startsWith('thread:')) return [keys.thread(topic.slice('thread:'.length))]
  if (topic === 'threads') return [keys.threads]
  if (topic === 'inbox') return [['inbox']]
  if (topic === 'mrs') return [keys.mrs]
  return []
}

/** Calls `listener` for every event while the calling component is mounted. */
export function useBusEvents(listener: Listener) {
  const latest = useRef(listener)
  useEffect(() => {
    latest.current = listener
  })
  useEffect(() => bus.listen((event) => latest.current(event)), [])
}

/**
 * The lists every page shows, by their keys' first part: each is fetched whole, and a large change or an import
 * announces them many times a second while it's recorded. A burst fetches them again at most this often.
 */
const SPACED_MS = 1000
const SPACED = new Set(['threads', 'projects', 'graph'])

type RefetchType = 'active' | 'all'

interface Spaced {
  at: number
  timer?: ReturnType<typeof setTimeout>
  waiting: Map<string, [readonly unknown[], RefetchType]>
}

/**
 * Fetches again what an event says changed. A fetch under way finishes rather than starting over: a burst of
 * events, such as an import's, would otherwise restart a slow one until requests pile up past what the browser
 * allows. What changed after it began is fetched once more when it ends, else a turn's last words could miss it.
 * The lists in `SPACED` are fetched at once after a quiet spell, then at most every `SPACED_MS` while changes go on.
 */
export class Refetcher {
  /** What to fetch again once its fetch ends: whether inactive queries too. */
  private readonly again = new Map<string, RefetchType>()
  /** For each spaced list, when it was last fetched again, and what waits for its next turn. */
  private readonly spaced = new Map<string, Spaced>()
  private readonly queries: QueryClient

  constructor(queries: QueryClient) {
    this.queries = queries
  }

  /** Watches for fetches ending; answers how to stop. */
  start(): () => void {
    const unsubscribe = this.queries.getQueryCache().subscribe(({ query }) => {
      const refetchType = this.again.get(query.queryHash)
      if (query.state.fetchStatus === 'fetching' || !refetchType) return
      this.again.delete(query.queryHash)
      if (spacedGroup(query.queryKey)) this.refetch(query.queryKey, refetchType)
      else void this.queries.invalidateQueries({ queryKey: query.queryKey, exact: true, refetchType }, { cancelRefetch: false })
    })
    return () => {
      unsubscribe()
      for (const group of this.spaced.values()) clearTimeout(group.timer)
      this.spaced.clear()
    }
  }

  /** Fetches `queryKey` again where shown, or, with `all`, where kept but not shown too. */
  refetch(queryKey?: readonly unknown[], refetchType: RefetchType = 'active') {
    const name = spacedGroup(queryKey)
    if (name && queryKey) {
      const group: Spaced = this.spaced.get(name) ?? { at: Number.NEGATIVE_INFINITY, waiting: new Map() }
      this.spaced.set(name, group)
      const wait = group.at + SPACED_MS - Date.now()
      if (group.timer !== undefined || wait > 0) {
        const hash = JSON.stringify(queryKey)
        const before = group.waiting.get(hash)?.[1]
        group.waiting.set(hash, [queryKey, before === 'all' ? 'all' : refetchType])
        group.timer ??= setTimeout(() => {
          group.timer = undefined
          group.at = Date.now()
          const waiting = [...group.waiting.values()]
          group.waiting.clear()
          for (const [key, type] of waiting) this.fetchAgain(key, type)
        }, wait)
        return
      }
      group.at = Date.now()
    }
    this.fetchAgain(queryKey, refetchType)
  }

  private fetchAgain(queryKey: readonly unknown[] | undefined, refetchType: RefetchType) {
    for (const query of this.queries.getQueryCache().findAll({ queryKey })) {
      if (query.state.fetchStatus === 'fetching' && this.again.get(query.queryHash) !== 'all') {
        this.again.set(query.queryHash, refetchType)
      }
    }
    void this.queries.invalidateQueries({ queryKey, refetchType }, { cancelRefetch: false })
  }

  /** Reads on the histories of the threads kept warm. */
  refetchWarm() {
    for (const thread of warm.threads()) this.refetch(historyKey(thread), 'all')
  }
}

/**
 * Gives up the reads under way and fetches everything again: one waiting on a dead connection would otherwise keep
 * what it reads from ever refreshing, as [`Refetcher`] lets a fetch under way finish.
 */
export async function readAgain(queries: QueryClient) {
  const cancelled = queries.cancelQueries()
  abortReads()
  await cancelled
  await Promise.all([
    queries.invalidateQueries(),
    ...warm.threads().map((thread) => queries.refetchQueries({ queryKey: historyKey(thread), exact: true })),
  ])
}

function spacedGroup(queryKey: readonly unknown[] | undefined): string | undefined {
  const first = queryKey?.[0]
  return typeof first === 'string' && SPACED.has(first) ? first : undefined
}

/** How long a burst of `lagged` events counts as one. */
const LAGGED_MS = 1000

/** Fetches again what an event says changed (ADR 0021). */
export function useBusInvalidation() {
  const queries = useQueryClient()
  const laggedAt = useRef(0)
  const [refetcher] = useState(() => new Refetcher(queries))
  useEffect(() => refetcher.start(), [refetcher])
  const refetch = (queryKey?: readonly unknown[]) => refetcher.refetch(queryKey)
  useEffect(
    () =>
      bus.onResume(() => {
        // Its `lagged` follows at once; everything is fetched again here instead, once the reads under way are given up.
        laggedAt.current = Date.now()
        void readAgain(queries)
      }),
    [queries],
  )
  useBusEvents((event) => {
    // What a thread's opening asked for in one answer is read on its own from now on (ADR 0195).
    if ('thread' in event && typeof event.thread === 'string') letGo(event.thread)
    else if (event.event === 'lagged' || event.event === 'approvals') letGo()
    switch (event.event) {
      case 'threads':
        refetch(keys.threads)
        refetch(keys.projects)
        refetch(['graph'])
        break
      case 'thread':
        refetch(keys.thread(event.thread))
        if (warm.has(event.thread)) refetcher.refetch(historyKey(event.thread), 'all')
        refetch(['graph'])
        break
      case 'queue':
        refetch(keys.queue(event.thread))
        break
      case 'files':
        refetch(keys.filesBehind(event.thread))
        break
      case 'inbox':
        refetch(['inbox'])
        break
      case 'mrs':
        refetch(keys.mrs)
        refetch(keys.projects)
        refetch(['graph'])
        break
      case 'agents':
        refetch(keys.agents)
        break
      case 'asks':
        refetch(keys.asks)
        break
      case 'cloud_calls':
        refetch(keys.cloudCalls)
        break
      case 'research':
        refetch(keys.research)
        break
      case 'approvals':
        refetch(['approvals'])
        break
      case 'mcp_proposals':
        refetch(keys.mcpProposals(event.thread))
        break
      case 'daemon_restart':
        refetch(keys.daemon)
        break
      case 'status':
        refetch(keys.status)
        break
      case 'workspaces':
        refetch(keys.workspaces)
        break
      case 'plugins':
        refetch(keys.plugins)
        break
      case 'mcp_servers':
        refetch(keys.mcpServers)
        break
      case 'large_scans':
        refetch(keys.largeScans)
        break
      case 'appearance':
        refetch(keys.themes)
        break
      case 'lan':
        refetch(keys.lan)
        break
      case 'lagged':
        if (Date.now() - laggedAt.current < LAGGED_MS) break
        laggedAt.current = Date.now()
        refetch()
        refetcher.refetchWarm()
        break
      default:
        break
    }
  })
}

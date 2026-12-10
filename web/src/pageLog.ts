// The page tells the daemon's log of itself (ADR 0173): how long views took
// to show, errors nothing caught, and the event socket coming back. Sent in
// batches, and never from the hosted app, whose server keeps no such log.

import { useEffect, useRef, useState } from 'react'
import { type ClientEvent, token } from './api'
import { apiUrl, hosted } from './served'

export const SEND_EVERY_MS = 5000
export const AT_MOST_A_POST = 20
/** What waits beyond this is dropped: a page throwing in a loop mustn't grow without end. */
const AT_MOST_WAITING = 200
/** The most a `keepalive` request may carry is 64 KiB, across all of a page's. */
const KEEPALIVE_BYTES = 60_000
export const MESSAGE_KEPT = 500
export const STACK_KEPT = 4000

let waiting: ClientEvent[] = []
let timer: ReturnType<typeof setTimeout> | null = null

function cut(text: string, kept: number): string {
  return text.length > kept ? `${text.slice(0, kept)}…` : text
}

function kept(event: ClientEvent): ClientEvent {
  if (event.kind !== 'error') return event
  return {
    ...event,
    message: cut(event.message, MESSAGE_KEPT),
    stack: event.stack === null ? null : cut(event.stack, STACK_KEPT),
  }
}

export function tell(event: ClientEvent) {
  try {
    if (hosted() || waiting.length >= AT_MOST_WAITING) return
    waiting.push(kept(event))
    timer ??= setTimeout(send, SEND_EVERY_MS)
  } catch {
    // Telling the log of the page must never break the page.
  }
}

function post(events: ClientEvent[], keepalive: boolean) {
  try {
    void fetch(apiUrl('/api/client-log'), {
      method: 'POST',
      keepalive,
      headers: { Authorization: `Bearer ${token()}`, 'X-Silt-Request': '1', 'Content-Type': 'application/json' },
      body: JSON.stringify({ events }),
    }).catch(() => undefined)
  } catch {
    // As above: a page that can't reach its daemon has nothing to tell it with.
  }
}

export function send() {
  timer = null
  const events = waiting.splice(0, AT_MOST_A_POST)
  if (events.length > 0) post(events, false)
  if (waiting.length > 0) timer = setTimeout(send, SEND_EVERY_MS)
}

/** The page is going, and its timers with it: one `keepalive` post outlives it. */
export function sendLast() {
  if (timer !== null) clearTimeout(timer)
  timer = null
  const events = waiting.splice(0, AT_MOST_A_POST)
  while (events.length > 1 && JSON.stringify({ events }).length > KEEPALIVE_BYTES) events.pop()
  waiting = []
  if (events.length > 0) post(events, true)
}

/** For tests: forgets what waits. */
export function forget() {
  if (timer !== null) clearTimeout(timer)
  timer = null
  waiting = []
}

function sourceOf(event: ErrorEvent): string | null {
  if (!event.filename) return null
  let file = event.filename
  try {
    file = new URL(event.filename).pathname
  } catch {
    // Not a URL: kept as given.
  }
  return `${file}:${event.lineno}`
}

function errorOf(reason: unknown): Pick<Extract<ClientEvent, { kind: 'error' }>, 'message' | 'stack'> {
  if (reason instanceof Error) return { message: reason.message || reason.name, stack: reason.stack ?? null }
  return { message: String(reason), stack: null }
}

let started = false

export function startPageLog() {
  if (started || hosted() || typeof window === 'undefined') return
  started = true
  window.addEventListener('error', (event) => {
    const { message, stack } = errorOf(event.error ?? event.message)
    tell({ kind: 'error', message: event.message || message, source: sourceOf(event), stack })
  })
  window.addEventListener('unhandledrejection', (event) => {
    tell({ kind: 'error', source: null, ...errorOf(event.reason) })
  })
  window.addEventListener('pagehide', sendLast)
}

/** When the latest navigation began; the first is the page's own load, which began at 0. */
let navigatedAt: number | null = null
let navigations = 0
/** The navigation each view was last told in, by view and thread. */
const toldIn = new Map<string, number>()

export function navigated() {
  navigatedAt = navigatedAt === null ? 0 : performance.now()
  navigations += 1
}

/**
 * Tells the log how long `view` took to show, once `ready` first holds: from the navigation that opened it with
 * `fromNavigation`, else from its mount. Timed from a navigation, a view shown again in the same one, as when a
 * thread's address changes to its full id and the page mounts it afresh, isn't told twice.
 */
export function useShown(view: string, thread: string | null, ready: boolean, fromNavigation = false) {
  const [opened] = useState(() => ({
    at: fromNavigation ? (navigatedAt ?? performance.now()) : performance.now(),
    navigation: fromNavigation ? navigations : null,
  }))
  const told = useRef(false)
  useEffect(() => {
    if (!ready || told.current) return
    told.current = true
    if (opened.navigation !== null) {
      const key = `${view}:${thread}`
      if (toldIn.get(key) === opened.navigation) return
      toldIn.set(key, opened.navigation)
    }
    tell({ kind: 'shown', view, ms: Math.max(0, Math.round(performance.now() - opened.at)), thread })
  }, [ready, view, thread, opened])
}

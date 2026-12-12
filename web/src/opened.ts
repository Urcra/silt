// What a thread's page reads as it opens, asked for in one answer per side of the daemon rather than a request per
// part (ADR 0195). Each part read while its answer is under way, or just after, is taken from it once; later reads,
// and any after news of the thread, go to the part's own route.

import type { ThreadOpened } from './api.generated'

export type Part = keyof ThreadOpened

const FILES: ReadonlySet<Part> = new Set(['unwritten', 'waiting', 'handoff'])

/** Which answer a part comes in: the agent's side's, or the files'. */
export function sideOf(part: Part): 'agent' | 'files' {
  return FILES.has(part) ? 'files' : 'agent'
}

/** How long an answer's parts are taken after it came, for views that mount once the first page is drawn. */
export const KEPT_MS = 5_000

interface Held {
  answer: Promise<ThreadOpened | null>
  /** The parts already taken from it. */
  taken: Set<Part>
}

const held = new Map<string, Held>()
const keyOf = (thread: string, side: 'agent' | 'files') => `${side}:${thread}`

/** Holds `answer`, one side's for `thread`, for the reads of its parts until it's let go of. */
export function hold(thread: string, side: 'agent' | 'files', answer: Promise<ThreadOpened>) {
  const key = keyOf(thread, side)
  const kept: Held = { answer: answer.catch(() => null), taken: new Set() }
  held.set(key, kept)
  void kept.answer.then(() =>
    setTimeout(() => {
      if (held.get(key) === kept) held.delete(key)
    }, KEPT_MS),
  )
}

/** Whether an answer for `thread`'s side is held. */
export function holding(thread: string, side: 'agent' | 'files'): boolean {
  return held.has(keyOf(thread, side))
}

/** Lets go of what's held for `thread`, or for every thread: something changed since it was asked for. */
export function letGo(thread?: string) {
  if (thread === undefined) held.clear()
  else for (const side of ['agent', 'files'] as const) held.delete(keyOf(thread, side))
}

/** Part `part` of `thread`'s answer, once, while it's held and has it; otherwise what `read` reads. */
export async function fromOpened<T>(thread: string, part: Part, read: () => Promise<T>): Promise<T> {
  const key = keyOf(thread, sideOf(part))
  const kept = held.get(key)
  if (kept && !kept.taken.has(part)) {
    kept.taken.add(part)
    const answer = await kept.answer
    // Let go of meanwhile: news of the thread came after it was asked for.
    if (answer && part in answer && held.get(key) === kept) return (answer[part] ?? null) as T
  }
  return read()
}

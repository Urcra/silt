import { afterEach, expect, test, vi } from 'vitest'
import { api } from './api'
import type { ThreadOpened } from './api.generated'
import { KEPT_MS, fromOpened, hold, letGo } from './opened'

afterEach(() => {
  letGo()
  vi.useRealTimers()
})

test('an incomplete bundled status cannot tell the composer that the thread has no agent', async () => {
  hold('t', 'agent', Promise.resolve({ live: {} } as ThreadOpened))
  await expect(api.live('t')).rejects.toThrow('Incomplete thread status')
})

const turns = [{ number: 1 }] as unknown as ThreadOpened['turns']

test("a part is taken from the thread's answer once, and read on its own after", async () => {
  hold('t', 'agent', Promise.resolve({ turns, design: null }))
  const read = vi.fn(() => Promise.resolve('read'))
  expect(await fromOpened('t', 'turns', read)).toBe(turns)
  expect(await fromOpened('t', 'design', read)).toBeNull()
  expect(await fromOpened('t', 'turns', read)).toBe('read')
  expect(read).toHaveBeenCalledTimes(1)
})

test('a part the answer left out, or one of the other side, is read on its own', async () => {
  hold('t', 'agent', Promise.resolve({ turns }))
  const read = vi.fn(() => Promise.resolve('read'))
  expect(await fromOpened('t', 'queue', read)).toBe('read')
  expect(await fromOpened('t', 'waiting', read)).toBe('read')
  expect(await fromOpened('other', 'turns', read)).toBe('read')
  expect(read).toHaveBeenCalledTimes(3)
})

test('an answer that fails, or news of the thread while it was under way, sends each read to its own route', async () => {
  hold('t', 'files', Promise.reject(new Error('404')))
  const read = vi.fn(() => Promise.resolve('read'))
  expect(await fromOpened('t', 'waiting', read)).toBe('read')
  let answer!: (opened: ThreadOpened) => void
  hold('t', 'agent', new Promise((resolve) => (answer = resolve)))
  const reading = fromOpened('t', 'turns', read)
  letGo('t')
  answer({ turns })
  expect(await reading).toBe('read')
})

test('an answer is let go of a while after it came', async () => {
  vi.useFakeTimers()
  hold('t', 'agent', Promise.resolve({ turns }))
  await vi.advanceTimersByTimeAsync(KEPT_MS + 1)
  const read = vi.fn(() => Promise.resolve('read'))
  expect(await fromOpened('t', 'turns', read)).toBe('read')
})

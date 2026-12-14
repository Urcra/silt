import { afterEach, expect, test } from 'vitest'
import { statsServed } from './diffStats'

afterEach(() => document.querySelector('meta[name="silt-served-by"]')?.remove())

test("a hosted page asks for a merge request's stats, but not a thread's, which no server holds", () => {
  expect(statsServed({})).toBe(true)
  const meta = document.createElement('meta')
  meta.name = 'silt-served-by'
  meta.content = 'server'
  document.head.append(meta)
  expect(statsServed({})).toBe(false)
  expect(statsServed({ mr: 'm1' })).toBe(true)
})

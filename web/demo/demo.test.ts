import { beforeAll, expect, test, vi } from 'vitest'
import type { HistoryPage, MrDetails, ThreadSummary } from '../src/api.generated'
import { parseFiles } from '../src/diffParse'
import { install } from './daemon'
import { diffOf, statsOf } from './diff'
import { MR, RETRY } from './world'

const ask = async <T>(method: string, path: string, body?: unknown): Promise<T> => {
  const response = await fetch(path, { method, body: body === undefined ? undefined : JSON.stringify(body) })
  if (!response.ok) throw new Error(`${method} ${path}: ${response.status}`)
  return (await response.json()) as T
}

const threads = () => ask<ThreadSummary[]>('GET', '/api/threads')
const history = (id: string) => ask<HistoryPage>('GET', `/api/threads/${id}/history`)

beforeAll(() => {
  vi.useFakeTimers({ shouldAdvanceTime: false })
  install()
})

test('a diff made here reads as the app reads git’s, with the counts beside it', () => {
  const lines = Array.from({ length: 30 }, (_, at) => `line ${at}`)
  const after = lines.map((line, at) => (at === 2 || at === 25 ? `${line} changed` : line))
  const files = {
    'a.rs': { before: lines.join('\n'), after: after.join('\n') },
    'new.rs': { before: null, after: 'one\ntwo\n' },
    'same.rs': { before: 'x', after: 'x' },
  }
  const parsed = parseFiles(diffOf(files))
  expect(parsed.map((file) => [file.path, file.added, file.removed, file.hunks.length])).toEqual([
    ['a.rs', 2, 2, 2],
    ['new.rs', 2, 0, 1],
  ])
  expect(parsed[0].hunks.map((hunk) => hunk.header.slice(0, 19))).toEqual(['@@ -1,6 +1,6 @@', '@@ -23,7 +23,7 @@'])
  expect(statsOf(files).totals).toMatchObject({ files: 2, added: 4, removed: 2 })
})

test('allowing what the agent asked goes on with its turn, and refusing says so', async () => {
  const before = (await history(RETRY)).total
  await ask('POST', `/api/threads/${RETRY}/agent/answer`, { permission: 1, option: 'allow' })
  await vi.advanceTimersByTimeAsync(20_000)
  const page = await history(RETRY)
  expect(page.total).toBeGreaterThan(before)
  expect(page.entries.at(-1)?.text).toContain('41 tests pass')
  expect((await threads()).find((thread) => thread.id === RETRY)?.agent_state).toBe('idle')
})

test('a prompt says that no model reads it, and its changes hold what was typed', async () => {
  const id = await ask<string>('POST', '/api/agents/start', {
    agent: 'codex-acp',
    clone: '/home/you/work/ferry',
    preset: 'full_access',
    prompt: 'Add a dry run',
  })
  await vi.advanceTimersByTimeAsync(30_000)
  const said = (await history(id)).entries.map((entry) => entry.text).join('\n')
  expect(said).toContain('no model')
  expect(await ask<string>('GET', `/api/threads/${id}/diff`)).toContain('+Add a dry run')
})

test('approving the merge request brings its change into the thread it was made for', async () => {
  const { mr } = await ask<MrDetails>('GET', `/api/mrs/${MR}`)
  expect(await ask<string>('GET', `/api/threads/${mr.target}/diff`)).toBe('')
  await ask('POST', `/api/mrs/${MR}/approve`, {})
  expect(await ask<string>('GET', `/api/threads/${mr.target}/diff`)).toContain('HashSet')
  expect((await threads()).find((thread) => thread.id === mr.fork)?.merged).toBe(true)
})

test('what the demo leaves out answers with an error that says so', async () => {
  const response = await fetch('/api/models')
  expect(response.status).toBe(404)
  expect(((await response.json()) as { error: string }).error).toContain("isn't in the demo")
})

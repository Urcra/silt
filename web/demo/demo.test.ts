import { beforeAll, expect, test, vi } from 'vitest'
import type {
  AccessView,
  ApprovalView,
  CommentView,
  HistoryPage,
  LiveState,
  MrDetails,
  ThreadLink,
  ThreadSummary,
} from '../src/api.generated'
import { parseFiles } from '../src/diffParse'
import { install } from './daemon'
import { diffOf, statsOf } from './diff'
import { BUMP, MR, RETRY, STAGING } from './world'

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

test('a link can be made and shows in the list, and sent comments are marked so', async () => {
  const link = await ask<ThreadLink>('POST', `/api/threads/${RETRY}/links`, { days: 7, frozen: false, artifact: null })
  expect(link.url).toContain('demo-link')
  expect(await ask<ThreadLink[]>('GET', `/api/threads/${RETRY}/links`)).toHaveLength(1)
  const on = { on: 'lines', path: 'src/retry.rs', start: 5, end: 5 }
  const { id } = await ask<CommentView>('POST', `/api/threads/${RETRY}/comments`, { on, text: 'Why five?' })
  const [comment] = await ask<CommentView[]>('POST', `/api/threads/${RETRY}/comments/sent`, { comments: [id] })
  expect(comment).toMatchObject({ sent: true, location: { at: 'lines', start: 5 } })
})

test('reverting to a turn puts its files back and marks what came after', async () => {
  await ask('POST', `/api/threads/${RETRY}/revert`, { turn: 1 })
  const diff = await ask<string>('GET', `/api/threads/${RETRY}/diff`)
  expect(diff).toContain('+        let delay = self.ceiling;')
  expect(diff).not.toContain('random_range')
  const { entries } = await history(RETRY)
  expect([entries[0].rewound, entries.at(-1)?.rewound]).toEqual([false, true])
})

test('Auto’s refusal waits for the person, and goes through once they allow it', async () => {
  const { agent } = await ask<LiveState>('GET', `/api/threads/${BUMP}/live`)
  expect(agent?.escalations).toHaveLength(1)
  await ask('POST', `/api/threads/${BUMP}/agent/escalation`, { escalation: 1, allow: true, words: null })
  await vi.advanceTimersByTimeAsync(10_000)
  expect((await history(BUMP)).entries.at(-1)?.text).toContain('Pushed to')
})

test('the opening thread waits on a port, and goes on once it is approved', async () => {
  const [asked] = await ask<ApprovalView[]>('GET', `/api/approvals?thread=${STAGING}`)
  expect(asked.effects).toEqual([{ type: 'reach_port', port: 5432 }])
  const { refused } = await ask<AccessView>('GET', `/api/threads/${STAGING}/access`)
  expect(refused[0].why).toContain("isn't among the hosts")
  await ask('POST', `/api/approvals/${asked.id}`, { approve: true, hash: asked.hash, grant: null })
  await vi.advanceTimersByTimeAsync(20_000)
  expect((await history(STAGING)).entries.at(-1)?.text).toContain('That proves it')
  expect(await ask('GET', '/api/approvals')).toEqual([])
})

test('approving the merge request brings its change into the thread it was made for', async () => {
  const { mr } = await ask<MrDetails>('GET', `/api/mrs/${MR}`)
  expect(await ask<string>('GET', `/api/threads/${mr.target}/diff`)).toBe('')
  await ask('POST', `/api/mrs/${MR}/approve`, {})
  expect(await ask<string>('GET', `/api/threads/${mr.target}/diff`)).toContain('HashSet')
  expect((await threads()).find((thread) => thread.id === mr.fork)?.merged).toBe(true)
  expect((await history(mr.target)).entries.at(-1)?.kind).toBe('merge')
})

test('what the demo leaves out answers with an error that says so', async () => {
  const response = await fetch('/api/plugins/preview')
  expect(response.status).toBe(404)
  expect(((await response.json()) as { error: string }).error).toContain("isn't in the demo")
})

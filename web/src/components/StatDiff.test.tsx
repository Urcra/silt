import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import type { DiffStat, DiffStatsPage } from '../api'
import { FilesByStats, PendingFiles } from './StatDiff'

beforeEach(() => {
  // jsdom lays nothing out: a view is 400 px tall and a row 30, so the list draws the rows that fit in one.
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(400)
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(30)
  vi.stubGlobal(
    'ResizeObserver',
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  )
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

const THREAD = '0123456789abcdef0123456789abcdef'

/** A daemon holding a diff of `stats`: it answers a page of their stats, or a file's diff saying `said`. */
function daemon(stats: DiffStat[], said: string) {
  const asked: string[] = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (path: string) => {
      // A diff reads text and layout's settings too (ADR 0107); only the diffs asked for count here.
      if (!path.startsWith('/api/themes')) asked.push(path)
      if (path.includes('/diff/stats')) {
        const query = new URLSearchParams(path.split('?')[1])
        const filter = query.get('filter') ?? ''
        const matched = stats.filter((stat) => stat.path.includes(filter))
        const offset = Number(query.get('offset') ?? 0)
        const page: DiffStatsPage = {
          totals: { files: stats.length, added: 0, removed: 0, size: 0 },
          matched: matched.length,
          offset,
          stats: matched.slice(offset, offset + Number(query.get('limit') ?? 300)),
          counting: false,
        }
        return new Response(JSON.stringify(page))
      }
      return new Response(
        JSON.stringify(`diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-old\n+${said}\n`),
      )
    }),
  )
  return asked
}

const ONE: DiffStat[] = [{ path: 'src/a.rs', old_path: null, added: 1, removed: 1, binary: false, size: 80 }]

test('a diff too large to read whole draws only the files in view, and reads only the one opened', async () => {
  const stats: DiffStat[] = Array.from({ length: 450 }, (_, index) => ({
    path: index === 0 ? 'src/a.rs' : `.venv/lib/file${String(index).padStart(3, '0')}.py`,
    old_path: null,
    added: 3,
    removed: 0,
    binary: false,
    size: 2048,
  }))
  const asked = daemon(stats, 'fn opened() {}')
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div style={{ overflowY: 'auto' }}>
        <FilesByStats thread={THREAD} of={{ base: '' }} />
      </div>
    </QueryClientProvider>,
  )
  await waitFor(() => expect(screen.getByRole('button', { name: 'open src/a.rs' })).toBeInTheDocument())
  expect(screen.getAllByRole('button', { name: /^open / }).length).toBeLessThan(50)
  expect(asked).toEqual([`/api/threads/${THREAD}/diff/stats?limit=300`])

  fireEvent.click(screen.getByRole('button', { name: 'open src/a.rs' }))
  await waitFor(() => expect(screen.getByText('fn opened() {}')).toBeInTheDocument(), { timeout: 10_000 })
  expect(asked.slice(1)).toEqual([`/api/threads/${THREAD}/diff?path=src%2Fa.rs`])
}, 20_000)

test('a filter is asked of the daemon, which lists only the files it matches', async () => {
  const asked = daemon([...ONE, { path: 'src/b.rs', old_path: null, added: 1, removed: 0, binary: false, size: 40 }], 'fn b() {}')
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div style={{ overflowY: 'auto' }}>
        <FilesByStats thread={THREAD} of={{ base: '' }} filter="b.rs" />
      </div>
    </QueryClientProvider>,
  )
  await waitFor(() => expect(screen.getByRole('button', { name: 'open src/b.rs' })).toBeInTheDocument())
  expect(screen.queryByRole('button', { name: 'open src/a.rs' })).not.toBeInTheDocument()
  expect(asked).toEqual([`/api/threads/${THREAD}/diff/stats?limit=300&filter=b.rs`])
})

test("with git's changes hidden, a file is read without them", async () => {
  const asked = daemon(ONE, 'fn mine() {}')
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div style={{ overflowY: 'auto' }}>
        <FilesByStats thread={THREAD} of={{ base: '', hideGit: true }} />
      </div>
    </QueryClientProvider>,
  )
  fireEvent.click(await screen.findByRole('button', { name: 'open src/a.rs' }))
  await waitFor(() => expect(screen.getByText('fn mine() {}')).toBeInTheDocument())
  expect(asked).toEqual([
    `/api/threads/${THREAD}/diff/stats?git=hide&limit=300`,
    `/api/threads/${THREAD}/diff?git=hide&path=src%2Fa.rs`,
  ])
})

test("with other agents' changes hidden too, a file is read without either", async () => {
  const asked = daemon(ONE, 'fn ours() {}')
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div style={{ overflowY: 'auto' }}>
        <FilesByStats thread={THREAD} of={{ base: '', hideGit: true, hideOthers: true }} />
      </div>
    </QueryClientProvider>,
  )
  fireEvent.click(await screen.findByRole('button', { name: 'open src/a.rs' }))
  await waitFor(() => expect(screen.getByText('fn ours() {}')).toBeInTheDocument())
  expect(asked).toEqual([
    `/api/threads/${THREAD}/diff/stats?git=hide&others=hide&limit=300`,
    `/api/threads/${THREAD}/diff?git=hide&others=hide&path=src%2Fa.rs`,
  ])
})

test('a filter that matches none says so', async () => {
  daemon(ONE, 'fn a() {}')
  render(
    <QueryClientProvider client={new QueryClient()}>
      <div style={{ overflowY: 'auto' }}>
        <FilesByStats thread={THREAD} of={{ base: '' }} filter="nothing.rs" />
      </div>
    </QueryClientProvider>,
  )
  expect(await screen.findByText('No files match “nothing.rs”.')).toBeInTheDocument()
})

test('a diff read whole lists its files from their stats while their lines are on their way', () => {
  const stats: DiffStat[] = [
    { path: 'src/new.rs', old_path: 'src/old.rs', added: 2, removed: 1, binary: false, size: 120 },
    { path: 'README.md', old_path: null, added: 40, removed: 0, binary: false, size: 900 },
  ]
  render(<PendingFiles stats={stats} />)
  const pending = screen.getByTestId('diff-pending')
  expect(pending).toHaveAttribute('aria-busy', 'true')
  expect(screen.getByText('src/new.rs')).toBeInTheDocument()
  expect(screen.getByText('renamed from src/old.rs')).toBeInTheDocument()
  expect(screen.getByText('README.md')).toBeInTheDocument()
  expect(pending.querySelectorAll('section')).toHaveLength(2)
})

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act, cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import type { LogRun, LogsView } from '../api'
import { Toaster } from '../ui'
import { setToasts } from '../ui/toasts'
import { LogsSettings } from './Logs'

const MB = 1024 * 1024

/** `hours:minutes` today, or `days` before, in the local time zone, as the log's UTC times. */
function at(hours: number, minutes: number, days = 0, seconds = 0): string {
  const when = new Date()
  when.setDate(when.getDate() - days)
  when.setHours(hours, minutes, seconds, 0)
  return when.toISOString()
}

const SLOW: LogsView = {
  runs: 2,
  kept_bytes: 3.1 * MB,
  keeps_at_most_bytes: 80 * MB,
  current: {
    started: at(0, 1),
    version: '0.0.1 (dev 3d5874a)',
    stopped_before: false,
    answered_after_ms: 42_200,
    slowest_step: { step: 'tell_other_side', ms: 41_900 },
    warnings: 14,
    busiest: { side: 'agent', busy_pct: 97 },
    latest_warnings: [
      {
        ts: at(0, 3, 0, 1),
        level: 'WARN',
        from: 'agent',
        message: 'families are loaded and let go of again and again',
        subject: null,
        ms: null,
        detail: 'loaded=143 let_go=143 budget_mb=1024',
      },
      {
        ts: at(0, 2, 0, 58),
        level: 'WARN',
        from: 'agent',
        message: 'an event held its side; what else it had to do waited',
        subject: 'Tick',
        ms: 8000,
        detail: 'event=Tick ms=8000 parts="lock=0 tell=7998"',
      },
      {
        ts: at(0, 2, 0, 30),
        level: 'ERROR',
        from: 'page',
        message: "the page met an error it didn't catch",
        subject: null,
        ms: null,
        detail: 'message="Probe rejection"',
      },
    ],
  },
}

const HEALTHY_RUN: LogRun = {
  started: at(9, 12, 1),
  version: '0.0.1 (dev 3d5874a)',
  stopped_before: true,
  answered_after_ms: 1300,
  slowest_step: { step: 'sessions', ms: 400 },
  warnings: 0,
  busiest: { side: 'files', busy_pct: 3 },
  latest_warnings: [],
}

const HEALTHY: LogsView = { runs: 14, kept_bytes: 22.6 * MB, keeps_at_most_bytes: 80 * MB, current: HEALTHY_RUN }

type Answer = LogsView | { status: number; error: string } | 'never'

/** Answers the section's reads with `answers` in turn, the last one again after; and the report with `report`. */
function serve(answers: Answer[], report: () => Promise<Response> = async () => zip()) {
  const reads = { logs: 0, report: 0 }
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string) => {
      if (url.endsWith('/api/logs/report')) {
        reads.report += 1
        return report()
      }
      if (url.endsWith('/api/logs')) {
        const answer = answers[Math.min(reads.logs, answers.length - 1)]
        reads.logs += 1
        if (answer === 'never') return new Promise<Response>(() => {})
        if ('error' in answer) return new Response(JSON.stringify({ error: answer.error }), { status: answer.status })
        return new Response(JSON.stringify(answer))
      }
      return new Response('{}', { status: 404 })
    }),
  )
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <LogsSettings />
      <Toaster />
    </QueryClientProvider>,
  )
  return reads
}

function zip(): Response {
  return new Response('PK', {
    headers: { 'Content-Type': 'application/zip', 'Content-Disposition': 'attachment; filename="silt-report-20261210.zip"' },
  })
}

const section = () => screen.getByRole('region', { name: 'Logs' })

beforeEach(() => {
  // A run that started a minute after midnight is still today's, whenever the test runs.
  vi.useFakeTimers({ toFake: ['Date'] })
  const noon = new Date()
  noon.setHours(12, 0, 0, 0)
  vi.setSystemTime(noon)
  // jsdom has no object URLs.
  URL.createObjectURL = vi.fn(() => 'blob:report')
  URL.revokeObjectURL = vi.fn()
})

afterEach(() => {
  cleanup()
  setToasts([])
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
})

test('a slow start says how long it took, its slowest step, and its latest warnings', async () => {
  serve([SLOW])
  const run = await screen.findByTestId('logs-run')
  expect(section()).toHaveTextContent('2 runs · 3.1 MB kept of 80 MB')
  expect(within(run).getByRole('img', { name: 'Slow' })).toBeInTheDocument()
  expect(run).toHaveTextContent('This run started at 00:01')
  expect(run).toHaveTextContent('0.0.1 (dev 3d5874a)')
  expect(within(run).getByText('Answering after').nextSibling).toHaveTextContent('42.2 s')
  expect(within(run).getByText('Slowest step of the start').nextSibling).toHaveTextContent('tell_other_side · 41.9 s')
  expect(within(run).getByText('Warnings this run').nextSibling).toHaveTextContent('14')
  expect(within(run).getByText('Busiest last minute').nextSibling).toHaveTextContent("agent's side · 97%")

  expect(within(run).getByText('Warnings this run').nextSibling?.firstChild).toHaveClass('text-warn-fg')
  const warnings = within(screen.getByRole('list', { name: 'Latest warnings' })).getAllByRole('listitem')
  expect(warnings).toHaveLength(3)
  expect(warnings[0]).toHaveTextContent('00:03:01')
  expect(warnings[0]).toHaveTextContent('agent')
  expect(warnings[0]).toHaveTextContent('Families are loaded and let go of again and again')
  expect(within(warnings[0]).getByText('loaded=143 let_go=143 budget_mb=1024')).toBeInTheDocument()
  expect(warnings[1]).toHaveTextContent('An event held its side: Tick, 8.0 s')
  expect(warnings[1]).not.toHaveTextContent('what else it had to do waited')
  expect(within(warnings[1]).getByTitle('An event held its side; what else it had to do waited')).toBeInTheDocument()
  expect(within(warnings[2]).getByText('page')).toHaveClass('text-danger')
  expect(screen.getByRole('button', { name: 'Download a report' })).toBeEnabled()
  expect(section()).toHaveTextContent('In a terminal: silt daemon logs --report.')
})

test('a healthy run started yesterday, with no warnings to list', async () => {
  serve([HEALTHY])
  const run = await screen.findByTestId('logs-run')
  expect(section()).toHaveTextContent('14 runs · 22.6 MB kept of 80 MB')
  expect(within(run).getByRole('img', { name: 'Healthy' })).toBeInTheDocument()
  expect(run).toHaveTextContent('This run started yesterday at 09:12')
  expect(within(run).getByText('Warnings this run').nextSibling).toHaveTextContent('None')
  expect(within(run).getByText('Busiest last minute').nextSibling).toHaveTextContent("files' side · 3%")
  expect(screen.queryByText('Latest warnings')).toBeNull()
})

test('a run older than yesterday is told by its date, and one not answering yet says so', async () => {
  serve([
    {
      runs: 1,
      kept_bytes: 2337,
      keeps_at_most_bytes: 80 * MB,
      current: { ...HEALTHY_RUN, started: at(9, 12, 3), answered_after_ms: null, busiest: null },
    },
  ])
  const run = await screen.findByTestId('logs-run')
  expect(section()).toHaveTextContent('1 run · 3 KB kept of 80 MB')
  expect(run).toHaveTextContent(/This run started on \S+ \S+ at 09:12/)
  expect(within(run).getByRole('img', { name: 'Slow' })).toBeInTheDocument()
  expect(within(run).getByText('Answering after').nextSibling).toHaveTextContent(/^Not yet, [\d.]+ s in$/)
  expect(within(run).getByText('Answering after').nextSibling?.firstChild).toHaveClass('text-warn-fg')
  expect(within(run).getByText('Busiest last minute').nextSibling).toHaveTextContent('Not yet')
})

test('while the summary loads, the report can already be made', async () => {
  const reads = serve(['never'])
  expect(section()).toHaveAttribute('aria-busy', 'true')
  expect(section()).toHaveTextContent("The report doesn't wait for this summary, nor for the daemon's sides")
  expect(screen.queryByTestId('logs-run')).toBeNull()
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
  fireEvent.click(screen.getByRole('button', { name: 'Download a report' }))
  await vi.waitFor(() => expect(reads.report).toBe(1))
})

test('a daemon started by an older build has no log yet', async () => {
  serve([{ runs: 0, kept_bytes: 0, keeps_at_most_bytes: 80 * MB, current: null }])
  expect(await screen.findByText('Restart the daemon to start its log')).toBeInTheDocument()
  expect(section()).toHaveTextContent('Its next start, after an update or with silt daemon restart, writes the log')
  expect(screen.queryByRole('button', { name: 'Download a report' })).toBeNull()
})

test("a log that can't be read says why, and Retry reads it again", async () => {
  const reads = serve([
    {
      status: 500,
      error: "couldn't read the daemon's log: another program holds it open (Access is denied. (os error 5))",
    },
    { status: 500, error: "couldn't read the daemon's log: Input/output error (os error 5)" },
    HEALTHY,
  ])
  const alert = await screen.findByRole('alert')
  expect(alert).toHaveTextContent(
    "Couldn't read the daemon's log: another program holds it open (Access is denied. (os error 5)). Close what has logs\\daemon.jsonl open, then retry, or run silt daemon logs --report in a terminal.",
  )
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
  await vi.waitFor(() =>
    expect(screen.getByRole('alert')).toHaveTextContent(
      "Couldn't read the daemon's log: Input/output error (os error 5). Retry, or run silt daemon logs --report in a terminal.",
    ),
  )
  fireEvent.click(screen.getByRole('button', { name: 'Retry' }))
  expect(await screen.findByTestId('logs-run')).toBeInTheDocument()
  expect(reads.logs).toBe(3)
})

test('the report is made, then saved under the name the daemon gives it', async () => {
  let made: (response: Response) => void = () => {}
  serve([HEALTHY], () => new Promise<Response>((resolve) => (made = resolve)))
  const saved: string[] = []
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    saved.push(this.download)
  })
  fireEvent.click(await screen.findByRole('button', { name: 'Download a report' }))
  const making = screen.getByRole('button', { name: 'Making the report…' })
  expect(making).toBeDisabled()
  expect(making).toHaveAttribute('aria-busy', 'true')
  expect(section()).toHaveTextContent("your browser saves it when it's ready")

  await act(async () => made(zip()))
  await vi.waitFor(() => expect(saved).toEqual(['silt-report-20261210.zip']))
  expect(URL.createObjectURL).toHaveBeenCalledOnce()
  expect(screen.getByRole('button', { name: 'Download a report' })).toBeEnabled()
})

test("a report that can't be made says why in a toast", async () => {
  serve([HEALTHY], async () => new Response(JSON.stringify({ error: "couldn't write the report: disk full" }), { status: 500 }))
  fireEvent.click(await screen.findByRole('button', { name: 'Download a report' }))
  await vi.waitFor(() =>
    expect(screen.getAllByRole('alert').map((alert) => alert.textContent)).toContain("Couldn't write the report: disk full"),
  )
  expect(screen.getByRole('button', { name: 'Download a report' })).toBeEnabled()
})

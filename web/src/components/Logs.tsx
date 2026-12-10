// Settings › Logs (ADR 0173): what the daemon's log says of its latest run,
// and the report to attach to an issue. Both are read from the log's files,
// so they answer while the daemon's sides are stuck.

import { useQuery } from '@tanstack/react-query'
import { type ReactNode, useState } from 'react'
import { type LogRun, type LogWarning, type LogsView, api } from '../api'
import { useNow } from '../now'
import { keys, message } from '../query'
import { SETTINGS_HEADING } from '../settingsContext'
import { Banner, Button, Dot, EmptyState, Skeleton, Spinner, Tag, cx, toast } from '../ui'

const INTRO =
  'The daemon logs how long it took to start, each turn that held it up and what part of it did, and how busy it is. A report holds its last three runs, to attach to an issue or hand to an agent.'

/** A start this slow, or a run with warnings, is shown as one to look into. */
const SLOW_START_MS = 5000

const MB = 1024 * 1024

function megabytes(bytes: number): string {
  if (bytes < MB / 10) return `${Math.ceil(bytes / 1024)} KB`
  return `${Number((bytes / MB).toFixed(1))} MB`
}

/** A duration as the log's numbers read best: `40 ms`, `8.0 s`. */
function seconds(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`
}

function sideName(side: string): string {
  return side.endsWith('s') ? `${side}' side` : `${side}'s side`
}

function capitalised(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1)
}

/** In the person's time zone, but on a 24-hour clock whatever their locale, as a log's times read. */
function timeOf(at: Date, withSeconds = false): string {
  return at.toLocaleTimeString(undefined, {
    hour: '2-digit',
    minute: '2-digit',
    ...(withSeconds ? { second: '2-digit' } : {}),
    hourCycle: 'h23',
  })
}

/** When a run started: `at 22:19`, `yesterday at 09:12`, or `on Dec 3 at 09:12`. */
function startedWhen(iso: string, now: number): string {
  const at = new Date(iso)
  const time = timeOf(at)
  if (at.toDateString() === new Date(now).toDateString()) return `at ${time}`
  const yesterday = new Date(now)
  yesterday.setDate(yesterday.getDate() - 1)
  if (at.toDateString() === yesterday.toDateString()) return `yesterday at ${time}`
  // The month's name in English, as the sentence around it is.
  return `on ${at.toLocaleDateString('en', { month: 'short', day: 'numeric' })} at ${time}`
}

function Code({ children }: { children: ReactNode }) {
  return <code className="font-mono text-xs whitespace-nowrap">{children}</code>
}

function Head({ meta }: { meta?: ReactNode }) {
  return (
    <div className="flex min-h-7 items-center gap-2.5">
      <h2 className={SETTINGS_HEADING}>Logs</h2>
      {meta && <span className="ml-auto font-mono text-2xs text-fg-3">{meta}</span>}
    </div>
  )
}

function Intro() {
  return <p className="text-sm text-fg-2">{INTRO}</p>
}

/** How often the page looks again while the daemon hasn't answered yet: that's the hang it's opened for. */
const STILL_STARTING_EVERY_MS = 2000

export function LogsSettings() {
  const view = useQuery({
    queryKey: keys.logs,
    queryFn: api.logs,
    refetchInterval: (query) =>
      query.state.data?.current && query.state.data.current.answered_after_ms === null ? STILL_STARTING_EVERY_MS : false,
  })

  if (view.isError && !view.data) {
    return (
      <section aria-label="Logs" className="flex flex-col gap-3.5">
        <Head />
        <Intro />
        <Banner tone="danger" urgent>
          <Unreadable error={message(view.error)} />
        </Banner>
        <div className="flex flex-wrap items-center gap-3 pt-0.5">
          <Button onClick={() => void view.refetch()}>Retry</Button>
        </div>
      </section>
    )
  }

  if (!view.data) {
    return (
      <section aria-label="Logs" className="flex flex-col gap-3.5" aria-busy="true">
        <Head />
        <Intro />
        <RunLoading />
        <Report />
        <p className="text-xs text-fg-2">
          The report doesn't wait for this summary, nor for the daemon's sides: it's made even while they're stuck.
        </p>
      </section>
    )
  }

  const logs = view.data
  if (!logs.current) {
    return (
      <section aria-label="Logs" className="flex flex-col gap-3.5">
        <Head />
        <Intro />
        <EmptyState title="Restart the daemon to start its log">
          This daemon was started by an older build, which kept its log as text. Its next start, after an update or with{' '}
          <Code>silt daemon restart</Code>, writes the log a report is made from.
        </EmptyState>
      </section>
    )
  }

  return (
    <section aria-label="Logs" className="flex flex-col gap-3.5">
      <Head meta={<Kept logs={logs} />} />
      <Intro />
      <Run run={logs.current} />
      {logs.current.latest_warnings.length > 0 && <Warnings warnings={logs.current.latest_warnings} />}
      <Report />
      <p className="text-xs text-fg-2">
        Your home directory, the data dir and your user name are replaced in it. It holds paths, thread ids, timings and errors,
        not what agents said or files' contents.
        <span className="max-md:hidden">
          {' '}
          In a terminal: <Code>silt daemon logs --report</Code>.
        </span>
      </p>
    </section>
  )
}

function Kept({ logs }: { logs: LogsView }) {
  return (
    <>
      {logs.runs === 1 ? '1 run' : `${logs.runs} runs`} · {megabytes(logs.kept_bytes)}
      <span className="max-md:hidden"> kept of {megabytes(logs.keeps_at_most_bytes)}</span>
    </>
  )
}

/** What the daemon says when another program holds the log open, which only Windows refuses a read for. */
const HELD_OPEN = /another program holds it open/

function Unreadable({ error }: { error: string }) {
  const said = /^couldn['’]t read the daemon['’]s log/i.test(error) ? error : `couldn't read the daemon's log: ${error}`
  return (
    <>
      {capitalised(said)}
      {/[.!?]$/.test(said) ? '' : '.'}{' '}
      {HELD_OPEN.test(error) ? (
        <>
          Close what has <Code>logs\daemon.jsonl</Code> open, then retry, or run <Code>silt daemon logs --report</Code> in a
          terminal.
        </>
      ) : (
        <>
          Retry, or run <Code>silt daemon logs --report</Code> in a terminal.
        </>
      )}
    </>
  )
}

function Fact({ label, className, children }: { label: string; className?: string; children: ReactNode }) {
  return (
    <div className={cx('flex min-w-0 flex-col gap-0.5', className)}>
      <dt className="text-2xs text-fg-2">{label}</dt>
      <dd className="text-sm">{children}</dd>
    </div>
  )
}

function Run({ run }: { run: LogRun }) {
  const answered = run.answered_after_ms
  // A start still under way is timed by the second, as it may be the hang the page was opened for.
  const now = useNow(answered === null ? 1000 : 60_000)
  const started = Date.parse(run.started)
  const slowStart = answered === null ? now - started >= SLOW_START_MS : answered >= SLOW_START_MS
  const tone = slowStart || run.warnings > 0 ? 'warn' : 'ok'
  const label = slowStart ? 'Slow' : run.warnings > 0 ? 'With warnings' : 'Healthy'
  return (
    <div className="flex flex-col gap-2.5 rounded-md border border-line bg-elevated px-4 py-3 text-sm" data-testid="logs-run">
      <div className="flex items-center gap-2 font-medium">
        <Dot tone={tone} label={label} />
        <span data-volatile>This run started {startedWhen(run.started, now)}</span>
        {run.version && (
          <span className="ml-auto font-mono text-2xs font-normal text-fg-2 max-md:hidden" data-volatile>
            {run.version}
          </span>
        )}
      </div>
      <dl className="grid grid-cols-2 gap-3 md:grid-cols-4">
        <Fact label="Answering after">
          {answered === null ? (
            <span className={cx(slowStart ? 'font-medium text-warn-fg' : 'text-fg-2')} data-volatile>
              Not yet, {seconds(Math.max(0, now - started))} in
            </span>
          ) : (
            <span className={cx(answered >= SLOW_START_MS && 'font-medium text-warn-fg')} data-volatile>
              {seconds(answered)}
            </span>
          )}
        </Fact>
        <Fact label="Slowest step of the start" className="max-md:order-3 max-md:col-span-2">
          {run.slowest_step ? (
            <span data-volatile>
              <Code>{run.slowest_step.step}</Code> · {seconds(run.slowest_step.ms)}
            </span>
          ) : (
            <span className="text-fg-2">Not yet</span>
          )}
        </Fact>
        <Fact label="Warnings this run" className="max-md:order-2">
          <span className={cx(run.warnings > 0 && 'font-medium text-warn-fg')} data-volatile>
            {run.warnings === 0 ? 'None' : run.warnings}
          </span>
        </Fact>
        <Fact label="Busiest last minute" className="max-md:hidden">
          {run.busiest ? (
            <span data-volatile>
              {sideName(run.busiest.side)} · {run.busiest.busy_pct}%
            </span>
          ) : (
            <span className="text-fg-2">Not yet</span>
          )}
        </Fact>
      </dl>
    </div>
  )
}

function RunLoading() {
  const facts = [
    ['w-20', 'w-[60px]'],
    ['w-[120px]', 'w-[140px]'],
    ['w-[90px]', 'w-[30px]'],
    ['w-[100px]', 'w-[110px]'],
  ]
  return (
    <div className="flex flex-col gap-2.5 rounded-md border border-line bg-elevated px-4 py-3">
      <Skeleton className="h-3 w-[220px]" />
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        {facts.map(([label, value]) => (
          <div key={label} className="flex flex-col gap-1.5">
            <Skeleton className={cx('h-2.5', label)} />
            <Skeleton className={cx('h-3', value)} />
          </div>
        ))}
      </div>
    </div>
  )
}

/**
 * A warning's line as a person reads it: what happened, then what it was about and for how long, as
 * "An event held its side: `Tick`, 8.0 s". What the log says after a `;` explains it, kept for its title.
 */
function Headline({ warning }: { warning: LogWarning }) {
  const [what] = warning.message.split(';')
  const about = warning.subject !== null || warning.ms !== null
  return (
    <span title={capitalised(warning.message)}>
      {capitalised(what.trim())}
      {about && ': '}
      {warning.subject !== null && <Code>{warning.subject}</Code>}
      {warning.subject !== null && warning.ms !== null && ', '}
      {warning.ms !== null && seconds(warning.ms)}
    </span>
  )
}

function Warnings({ warnings }: { warnings: LogWarning[] }) {
  return (
    <>
      <h3 id="latest-warnings" className="pt-1 text-sm font-medium text-fg-1">
        Latest warnings
      </h3>
      <ul className="overflow-hidden rounded-md border border-line bg-elevated" aria-labelledby="latest-warnings">
        {warnings.map((warning, index) => (
          <li
            key={`${warning.ts}-${index}`}
            className="flex items-baseline gap-2.5 border-b border-line-subtle px-3.5 py-2 text-sm last:border-b-0 max-md:flex-wrap max-md:gap-y-0.5"
          >
            <span
              className="w-[58px] shrink-0 font-mono text-2xs text-fg-2 tabular-nums max-md:w-auto"
              title={new Date(warning.ts).toLocaleString()}
              data-volatile
            >
              {timeOf(new Date(warning.ts), true)}
            </span>
            <Tag tone={warning.level === 'ERROR' ? 'danger' : 'neutral'}>{warning.from}</Tag>
            <span className="min-w-0 flex-1 max-md:basis-full">
              <Headline warning={warning} />
              {warning.detail && (
                <small className="mt-0.5 block truncate font-mono text-2xs text-fg-2" title={warning.detail} data-volatile>
                  {warning.detail}
                </small>
              )}
            </span>
          </li>
        ))}
      </ul>
    </>
  )
}

function save(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob)
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.download = name
  anchor.click()
  setTimeout(() => URL.revokeObjectURL(url), 10_000)
}

function Report() {
  const [making, setMaking] = useState(false)
  const download = () => {
    setMaking(true)
    api.logsReport().then(
      ({ blob, name }) => {
        setMaking(false)
        save(blob, name ?? 'silt-report.zip')
      },
      (failure: unknown) => {
        setMaking(false)
        const said = message(failure)
        toast(capitalised(/^couldn['’]t/i.test(said) ? said : `couldn't make the report: ${said}`), 'danger')
      },
    )
  }
  return (
    <div className="flex flex-wrap items-center gap-3 pt-0.5">
      {making ? (
        <Button variant="primary" disabled aria-busy="true" className="max-md:w-full max-md:justify-center">
          <Spinner className="h-3 w-3" />
          Making the report…
        </Button>
      ) : (
        <Button variant="primary" icon="download" onClick={download} className="max-md:w-full max-md:justify-center">
          Download a report
        </Button>
      )}
      <span className="text-2xs text-fg-3 max-md:hidden">
        {making ? "your browser saves it when it's ready" : 'the last 3 runs, as a zip'}
      </span>
      <span role="status" className="sr-only">
        {making ? 'Making the report' : ''}
      </span>
    </div>
  )
}

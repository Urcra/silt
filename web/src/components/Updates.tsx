// Settings › Updates (ADR 0100, ADR 0129): which build this is and its
// channel, whether a newer one is out, and a dev build's update progress, as
// the runner writes it, through the daemon's restart.

import { useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useEffect, useRef, useState } from 'react'
import { type BuildView, type NewCommit, type StepView, type UpdateView, api } from '../api'
import { RESTART_WAIT_MS } from '../daemons'
import { inDesktop, relaunchDesktop } from '../desktop'
import { useNow } from '../now'
import { keys, message } from '../query'
import { SETTINGS_HEADING } from '../settingsContext'
import { ago } from '../time'
import { Button, Dot, Icon, Input, Spinner, Switch, Tag, cx, toast } from '../ui'
import { AgentCliSettings } from './AgentCliSettings'
import { inFlight, offReason, sameCommit, took, updateState, useUpdate } from '../updates'

/** Text with `code` spans, as the reasons are written. */
function Ticked({ text }: { text: string }) {
  return (
    <>
      {text.split('`').map((part, index) =>
        index % 2 === 1 ? (
          <code key={index} className="font-mono text-xs">
            {part}
          </code>
        ) : (
          part
        ),
      )}
    </>
  )
}

const short = (commit: string | null | undefined) => commit?.slice(0, 7) ?? ''

function Code({ children }: { children: ReactNode }) {
  return <code className="rounded-sm border border-line-subtle bg-surface-1 px-1 font-mono text-xs text-fg-1">{children}</code>
}

const CHANNEL = {
  stable: { label: 'Stable', tone: 'neutral' },
  nightly: { label: 'Nightly', tone: 'accent' },
  dev: { label: 'Dev', tone: 'info' },
} as const

function SourceEditor({
  source,
  close,
  disabled,
}: {
  source: NonNullable<UpdateView['update_source']>
  close: () => void
  disabled: boolean
}) {
  const queries = useQueryClient()
  const [repository, setRepository] = useState(source.repository ?? '')
  const [branch, setBranch] = useState(source.branch ?? '')
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string>()
  const save = async (reset: boolean) => {
    setSaving(true)
    setError(undefined)
    try {
      await api.setUpdateSource(reset ? null : { repository: repository.trim(), branch: branch.trim() })
      await queries.invalidateQueries({ queryKey: keys.update })
      close()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }
  return (
    <form
      className="flex flex-col gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        void save(false)
      }}
    >
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="flex min-w-0 flex-col gap-1 text-xs">
          Repository
          <Input
            className="w-full font-mono"
            value={repository}
            onChange={(event) => setRepository(event.target.value)}
            placeholder="owner/repository"
            required
            disabled={saving}
            autoCapitalize="none"
            spellCheck={false}
          />
        </label>
        <label className="flex min-w-0 flex-col gap-1 text-xs">
          Branch
          <Input
            className="w-full font-mono"
            value={branch}
            onChange={(event) => setBranch(event.target.value)}
            placeholder="main"
            required
            disabled={saving}
            autoCapitalize="none"
            spellCheck={false}
          />
        </label>
      </div>
      <p className="text-xs text-fg-2">
        Only choose a GitHub source you trust. Updates run its code on this machine. Saving checks the branch and leaves your Git
        remotes and checkout unchanged.
      </p>
      {error && (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {source.overridden && (
          <Button type="button" disabled={disabled || saving} onClick={() => void save(true)}>
            Use Git tracking
          </Button>
        )}
        <span className="flex-1" />
        <Button type="button" disabled={saving} onClick={close}>
          Cancel
        </Button>
        <Button type="submit" variant="primary" disabled={disabled || saving || !repository.trim() || !branch.trim()}>
          {saving ? 'Checking…' : 'Save source'}
        </Button>
      </div>
    </form>
  )
}

function RestartDaemon({ disabled }: { disabled: boolean }) {
  const queries = useQueryClient()
  const [pending, setPending] = useState(false)
  const [status, setStatus] = useState<string>()
  const [failure, setFailure] = useState<string>()
  const [from, setFrom] = useState<number>()
  useEffect(() => {
    if (from === undefined) return
    let stopped = false
    let timer: number
    let lastWaiting = Date.now()
    const check = async () => {
      const current = await api.daemon().catch(() => undefined)
      if (stopped) return
      if (current && current.started_ms !== from) {
        queries.setQueryData(keys.daemon, current)
        void queries.invalidateQueries({ queryKey: keys.update })
        setStatus(`Daemon restarted on ${current.version}.`)
        setFrom(undefined)
        return
      }
      if (current?.restart_waiting) {
        lastWaiting = Date.now()
        setStatus('Restart queued. Waiting for active agents to finish their turns.')
      } else if (Date.now() - lastWaiting >= RESTART_WAIT_MS) {
        setFailure('Could not confirm the restart. Check Settings › Daemons before retrying.')
        setStatus(undefined)
        setFrom(undefined)
        return
      } else {
        setStatus('Restarting daemon…')
      }
      timer = window.setTimeout(() => void check(), current?.restart_waiting ? 3000 : 1000)
    }
    void check()
    return () => {
      stopped = true
      window.clearTimeout(timer)
    }
  }, [from, queries])

  const restart = async () => {
    setPending(true)
    setFailure(undefined)
    setStatus('Requesting restart…')
    try {
      const before = await api.daemon()
      await api.restartDaemon(false)
      setFrom(before.started_ms)
    } catch (error) {
      setStatus(undefined)
      setFailure(message(error))
    } finally {
      setPending(false)
    }
  }
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 border-t border-line pt-3">
      {failure ? (
        <span role="alert" className="text-xs text-danger">
          {failure}
        </span>
      ) : (
        <span role="status" className="text-xs text-fg-2">
          {status ?? 'The daemon waits for active agents to finish their turns.'}
        </span>
      )}
      <Button icon="reload" onClick={() => void restart()} disabled={disabled || pending || from !== undefined}>
        Restart daemon
      </Button>
    </div>
  )
}

function UpdateSourceCard({
  view,
  busy,
  change,
  editing,
  setEditing,
}: {
  view: UpdateView
  busy: boolean
  change: (enabled: boolean) => void
  editing: boolean
  setEditing: (editing: boolean) => void
}) {
  const disabled = busy || view.checking || inFlight(view.run)
  const source = view.update_source
  if (!source) return null
  const { repository, branch, enabled, custom, divergence } = source
  const local = view.build.branch
  const compare =
    repository && branch && custom
      ? `https://github.com/Urcra/silt/compare/main...${repository.split('/')[0]}:${encodeURIComponent(branch)}`
      : undefined
  return (
    <div className="divide-y divide-line rounded-md border border-line bg-elevated text-sm">
      <div className="flex flex-col gap-2 px-4 py-3">
        <div className="flex items-center justify-between gap-2">
          <h3 className="font-medium">Update source</h3>
          {!editing && (
            <Button size="sm" disabled={disabled} onClick={() => setEditing(true)}>
              Edit source
            </Button>
          )}
        </div>
        {editing ? (
          <SourceEditor source={source} disabled={disabled} close={() => setEditing(false)} />
        ) : (
          <>
            <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-xs">
              <dt className="text-fg-2">Repository</dt>
              <dd className="break-all text-right font-mono">
                {repository ?? (branch ? 'Configured Git remote' : 'No upstream configured')}
              </dd>
              <dt className="text-fg-2">Branch</dt>
              <dd className="break-all text-right font-mono">{branch ?? '—'}</dd>
            </dl>
            {local && local !== 'main' && (
              <div className="flex items-center justify-between gap-3 pt-1">
                <div>
                  <p>Allow updates from this branch</p>
                  <p className="text-xs text-fg-2">
                    Updates build and run code from this source. Only enable it if you trust it.
                  </p>
                </div>
                <Switch
                  label="Allow updates from this branch"
                  on={enabled}
                  onChange={change}
                  disabled={busy || view.checking || inFlight(view.run) || (!enabled && !branch)}
                />
              </div>
            )}
          </>
        )}
      </div>
      {custom && enabled && (
        <div className="flex flex-col gap-2 px-4 py-3">
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <h3 className="font-medium">Upstream</h3>
            <span className="font-mono text-xs text-fg-2">Urcra/silt · main</span>
          </div>
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-xs">
            {divergence ? (
              <>
                <span>
                  ↑ {divergence.ahead} {divergence.ahead === 1 ? 'commit' : 'commits'} ahead
                </span>
                <span>
                  ↓ {divergence.behind} {divergence.behind === 1 ? 'commit' : 'commits'} behind
                </span>
              </>
            ) : (
              <span className="text-fg-2">{view.checking ? 'Comparing…' : 'Comparison unavailable'}</span>
            )}
            {compare && (
              <a className="ml-auto underline underline-offset-2" href={compare} target="_blank" rel="noreferrer">
                View differences
              </a>
            )}
          </div>
        </div>
      )}
    </div>
  )
}

function BuildCard({ build }: { build: BuildView }) {
  const channel = CHANNEL[build.channel]
  return (
    <div className="flex flex-col gap-1 rounded-md border border-line bg-elevated px-4 py-3 text-sm" data-testid="update-build">
      <div className="flex flex-wrap items-center gap-2">
        <Tag tone={channel.tone} className="font-sans">
          {channel.label}
        </Tag>
        {build.channel === 'stable' ? (
          <span>
            <Code>v{build.version}</Code> · installed from a release
          </span>
        ) : (
          <span>
            built from <Code>{short(build.commit) || 'an unknown commit'}</Code>
            {build.branch && (
              <>
                {' '}
                on <Code>{build.branch}</Code>
              </>
            )}
            {build.dirty && ' with local changes'}
            {build.channel === 'nightly' && ' · installed from the nightly release'}
          </span>
        )}
      </div>
      {build.channel === 'dev' && build.source && <span className="font-mono text-2xs text-fg-3">{build.source}</span>}
    </div>
  )
}

function Commits({ commits, ahead, now, lead }: { commits: NewCommit[]; ahead: number; now: number; lead: ReactNode }) {
  const [all, setAll] = useState(false)
  const shown = all ? commits : commits.slice(0, 5)
  const more = ahead - shown.length
  return (
    <div className="flex flex-col rounded-md border border-line bg-elevated text-sm" data-testid="update-commits">
      <div className="px-4 pt-3 pb-2 font-medium">
        {lead} {ahead} {ahead === 1 ? 'commit' : 'commits'} ahead
      </div>
      <ul className="flex flex-col pb-1.5">
        {shown.map((commit) => (
          <li key={commit.hash} className="flex items-baseline gap-2.5 px-4 py-1">
            <span className="shrink-0 font-mono text-2xs text-fg-3">{short(commit.hash)}</span>
            <span className="min-w-0 flex-1 truncate">{commit.subject}</span>
            <span className="shrink-0 text-2xs text-fg-3">{ago(commit.time * 1000, now)}</span>
          </li>
        ))}
      </ul>
      {more > 0 &&
        (shown.length < commits.length ? (
          <button
            type="button"
            className="self-start px-4 pb-3 text-xs text-accent-fg hover:underline"
            onClick={() => setAll(true)}
          >
            and {more} more
          </button>
        ) : (
          <span className="px-4 pb-3 text-xs text-fg-3">and {more} more</span>
        ))}
    </div>
  )
}

function Point({ tone, children }: { tone: 'ok' | 'accent' | 'idle'; children: ReactNode }) {
  return (
    <li className="flex items-start gap-2.5">
      <Dot tone={tone} className="mt-[7px] ml-1 mr-0.5" />
      <span>{children}</span>
    </li>
  )
}

function StepIcon({ step }: { step: StepView }) {
  switch (step.status) {
    case 'done':
      return <Icon name="check" className="h-[15px] w-[15px] text-ok" aria-label="done" />
    case 'active':
      return <Spinner label="running" className="h-3 w-3" />
    case 'waiting':
      return <Icon name="clock" className="h-[15px] w-[15px] text-accent-fg" aria-label="waiting" />
    case 'failed':
      return <Icon name="x" className="h-[15px] w-[15px] text-danger" aria-label="failed" />
    default:
      return <span role="img" aria-label="not yet" className="h-[9px] w-[9px] rounded-full border-[1.5px] border-line-strong" />
  }
}

function Steps({ view }: { view: UpdateView }) {
  const run = view.run
  if (!run) return null
  const waiting = run.outcome.kind === 'waiting' ? run.outcome.agents : 0
  const headline = run.outcome.kind === 'waiting' ? 'Installed' : 'Updating to'
  const left =
    run.expected_ms !== null && run.outcome.kind === 'running' ? Math.max(0, run.expected_ms - run.elapsed_ms) : undefined
  const meta =
    run.outcome.kind === 'running'
      ? [
          `${run.percent}%`,
          took(run.elapsed_ms),
          left !== undefined && left > 0 ? `about ${Math.max(1, Math.round(left / 60_000))}m left` : undefined,
        ]
          .filter(Boolean)
          .join(' · ')
      : run.outcome.kind === 'waiting'
        ? `took ${took(run.elapsed_ms)} · restart pending`
        : `stopped at ${took(run.elapsed_ms)}`
  return (
    <div className="flex flex-col gap-3 rounded-md border border-line bg-elevated px-4 py-3.5 text-sm" data-testid="update-steps">
      <div className="flex flex-wrap items-baseline gap-2">
        <span className="font-medium">
          {headline} {run.to && <Code>{short(run.to)}</Code>}
        </span>
        <span className="flex-1" />
        <span className="text-2xs text-fg-3">{meta}</span>
      </div>
      <div
        className="h-1 overflow-hidden rounded-full bg-surface-2"
        role="progressbar"
        aria-label="update progress"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={run.percent}
      >
        <div className="h-full rounded-full bg-accent transition-[width] duration-150" style={{ width: `${run.percent}%` }} />
      </div>
      <ol className="flex flex-col">
        {run.steps.map((step) => {
          const compiling = step.status === 'active' && step.compiled > 0
          const detail =
            step.status === 'done' && step.took_ms !== null
              ? took(step.took_ms)
              : step.status === 'waiting'
                ? `waiting for ${waiting} ${waiting === 1 ? 'agent' : 'agents'}`
                : step.status === 'failed'
                  ? `failed after ${took(step.took_ms ?? 0)}`
                  : step.status === 'skipped'
                    ? 'skipped'
                    : step.status === 'active' && !compiling
                      ? 'running'
                      : ''
          return (
            <li key={step.phase} className="flex flex-col gap-1 py-1.5" data-step={step.phase} data-status={step.status}>
              <div className="flex items-center gap-2.5">
                <span className="inline-flex h-4 w-4 shrink-0 items-center justify-center">
                  <StepIcon step={step} />
                </span>
                <span
                  className={cx(
                    'min-w-0 flex-1',
                    step.status === 'todo' || step.status === 'skipped'
                      ? 'text-fg-3'
                      : step.status === 'failed'
                        ? 'text-danger'
                        : 'text-fg-1',
                    (step.status === 'active' || step.status === 'waiting') && 'font-medium',
                  )}
                >
                  {step.label}
                </span>
                <span
                  className={cx(
                    'text-2xs',
                    step.status === 'failed' ? 'text-danger' : step.status === 'waiting' ? 'text-accent-fg' : 'text-fg-3',
                  )}
                >
                  {detail}
                </span>
              </div>
              {compiling && (
                <div className="flex items-center gap-2.5 pl-[26px]">
                  {step.expected_compiled !== null && (
                    <div className="h-1 max-w-[260px] flex-1 overflow-hidden rounded-full bg-surface-2">
                      <div
                        className="h-full rounded-full bg-accent"
                        style={{ width: `${Math.min(100, (100 * step.compiled) / step.expected_compiled)}%` }}
                      />
                    </div>
                  )}
                  <span className="font-mono text-2xs text-fg-3">
                    Compiling {step.compiled}
                    {step.expected_compiled !== null && ` of ~${step.expected_compiled}`} crates
                  </span>
                </div>
              )}
            </li>
          )
        })}
      </ol>
    </div>
  )
}

function Output({ lines, open, failed }: { lines: string[]; open: boolean; failed: boolean }) {
  const end = useRef<HTMLPreElement>(null)
  useEffect(() => {
    if (end.current) end.current.scrollTop = end.current.scrollHeight
  })
  if (lines.length === 0) return null
  const error = (line: string) => failed && /^\s*(error|-->|fatal)/i.test(line)
  return (
    <details open={open} className="flex flex-col gap-2">
      <summary className="cursor-pointer pb-2 text-xs text-fg-2">Output</summary>
      <pre
        ref={end}
        className="max-h-[320px] overflow-auto rounded-md border border-line bg-surface-1 px-3 py-2.5 font-mono text-output leading-relaxed text-fg-2"
        data-testid="update-output"
      >
        {lines.map((line, index) => (
          <span key={index} className={cx('block', error(line) && 'text-danger')}>
            {line || ' '}
          </span>
        ))}
      </pre>
    </details>
  )
}

/** Settings › Updates. */
export function UpdatesSettings() {
  const queries = useQueryClient()
  const update = useUpdate()
  const [editing, setEditing] = useState(false)
  const now = useNow(30_000)
  const [busy, setBusy] = useState<'check' | 'start' | 'restart' | 'source'>()
  const [error, setError] = useState<string>()
  const view = update.data
  const state = updateState(view)
  const branch = view?.build.branch ?? 'main'
  const targetBranch = view?.update_source?.branch ?? branch
  const refresh = () => void queries.invalidateQueries({ queryKey: keys.update })
  const act = (doing: 'check' | 'start' | 'restart' | 'source', call: () => Promise<unknown>) => {
    setBusy(doing)
    setError(undefined)
    call()
      .then(
        () => {
          refresh()
          // The runner takes a moment to write its first state.
          if (doing === 'start') window.setTimeout(refresh, 600)
        },
        (failure: unknown) => setError(message(failure)),
      )
      .finally(() => {
        if (doing === 'source') setBusy(undefined)
      })
    if (doing !== 'source') window.setTimeout(() => setBusy(undefined), doing === 'start' ? 1500 : 400)
  }
  // The daemon stops part-way and at the end: what it last said stands until the new one answers.
  const restarting = update.isError && view !== undefined && inFlight(view.run)

  if (!view) {
    return (
      <section aria-label="Updates" className="flex flex-col gap-3">
        <h2 className={SETTINGS_HEADING}>Updates</h2>
        {update.isError ? (
          <p className="text-xs text-danger">{message(update.error)}</p>
        ) : (
          <p className="text-sm text-fg-2">Looking…</p>
        )}
      </section>
    )
  }
  const availability = view.availability
  const checked = view.checking
    ? 'checking…'
    : view.checked_ms
      ? `checked ${ago(view.checked_ms, now)}${ago(view.checked_ms, now) === 'just now' ? '' : ' ago'}`
      : 'not checked yet'
  const showCheck = !inFlight(view.run) && (availability?.kind !== 'off' || !!view.update_source)
  const run = view.run
  const waitingAgents = run?.outcome.kind === 'waiting' ? run.outcome.agents : 0
  return (
    <section aria-label="Updates" className="flex flex-col gap-3.5" data-state={state}>
      <div className="flex min-h-7 items-center gap-2.5">
        <h2 className={SETTINGS_HEADING}>Updates</h2>
        <span className="flex-1" />
        {showCheck && (
          <>
            <span className="text-2xs text-fg-3">{checked}</span>
            <Button
              icon="reload"
              onClick={() => act('check', api.checkUpdate)}
              disabled={view.checking || busy !== undefined || (editing && !!view.update_source)}
            >
              Check now
            </Button>
          </>
        )}
      </div>
      <BuildCard build={view.build} />
      <UpdateSourceCard
        view={view}
        editing={editing && !!view.update_source}
        setEditing={setEditing}
        busy={busy !== undefined}
        change={(enabled) => act('source', () => api.setUpdateBranch(enabled))}
      />

      {state === 'up-to-date' && (
        <div className="flex items-center gap-2 px-0.5 text-sm">
          <Dot tone="ok" />
          <span>
            {view.build.channel === 'stable' ? (
              'This is the latest release.'
            ) : view.build.channel === 'nightly' ? (
              'This is the latest nightly.'
            ) : (
              <>
                Up to date with <Code>{targetBranch}</Code>
              </>
            )}
          </span>
        </div>
      )}

      {state === 'behind' && availability?.kind === 'behind' && (
        <>
          <Commits
            commits={availability.commits}
            ahead={availability.ahead}
            now={now}
            lead={
              <>
                <Code>{targetBranch}</Code> is
              </>
            }
          />
          <div className="flex flex-col gap-2 px-0.5 text-sm">
            <p className="text-xs font-medium text-fg-2">What happens</p>
            <ul className="flex flex-col gap-1.5">
              <Point tone="idle">
                Fast-forwards <Code>{branch}</Code>
                {view.build.source && (
                  <>
                    {' '}
                    in <Code>{view.build.source}</Code>
                  </>
                )}{' '}
                and runs <Code>just update</Code> there.
              </Point>
              <Point tone="idle">
                The daemon restarts on the new build. Agents keep running, and this window follows the daemon.
              </Point>
              {inDesktop() &&
                (view.relaunch ? (
                  <Point tone="accent">Relaunch the desktop app after updating to load the new window or interface.</Point>
                ) : (
                  <Point tone="idle">No desktop relaunch is expected.</Point>
                ))}
            </ul>
          </div>
          <div className="flex items-center gap-3 pt-1">
            <Button
              variant="primary"
              size="lg"
              icon="arrowUp"
              onClick={() => act('start', api.startUpdate)}
              disabled={busy !== undefined || view.checking || (editing && !!view.update_source)}
            >
              Update now
            </Button>
            <span className="text-2xs text-fg-3">you can keep working</span>
          </div>
        </>
      )}

      {(state === 'running' || state === 'waiting' || state === 'failed') && <Steps view={view} />}

      {restarting && (
        <div className="flex items-center gap-2 text-sm text-fg-2" role="status">
          <Spinner />
          The daemon is restarting; this page picks up where it was once it's back.
        </div>
      )}

      {state === 'waiting' && (
        <div className="flex flex-col gap-2.5 rounded-md bg-accent-tint px-4 py-3 text-sm" role="status">
          <span>
            <span className="font-medium">Installed.</span> {waitingAgents} {waitingAgents === 1 ? 'agent is' : 'agents are'}{' '}
            mid-turn, so the daemon restarts on the new build once they finish.
          </span>
          <div className="flex flex-wrap items-center gap-2.5">
            <Button variant="danger" onClick={() => act('restart', api.restartForUpdate)} disabled={busy === 'restart'}>
              Restart now
            </Button>
            <span className="text-2xs text-fg-3">ends their turns; the threads keep what they recorded</span>
          </div>
        </div>
      )}

      {state === 'failed' && run?.outcome.kind === 'failed' && (
        <div className="flex flex-col gap-1.5 rounded-md bg-danger-tint px-4 py-3 text-sm" role="alert">
          <span className="font-medium text-danger">
            <Ticked text={run.outcome.message} />
          </span>
          <span className="text-fg-1">
            Silt still runs <Code>{short(view.build.commit)}</Code>. Whatever the update installed before it stopped stays
            installed.
          </span>
        </div>
      )}

      {(state === 'running' || state === 'failed') && (
        <Output lines={view.output} open={state === 'failed'} failed={state === 'failed'} />
      )}

      {state === 'failed' && (
        <div className="flex flex-wrap items-center gap-2">
          <Button
            variant="primary"
            onClick={() => act('start', api.startUpdate)}
            disabled={busy !== undefined || view.checking || (editing && !!view.update_source)}
          >
            Retry
          </Button>
          <Button
            onClick={() =>
              void navigator.clipboard.writeText(view.output.join('\n')).then(
                () => toast('Copied the output', 'ok'),
                () => toast('Could not copy the output', 'danger'),
              )
            }
          >
            Copy output
          </Button>
          <span className="text-2xs text-fg-3">
            full output in <span className="font-mono">{view.output_path}</span>
          </span>
        </div>
      )}

      {state === 'running' && (
        <p className="text-2xs text-fg-3">
          You can keep working. If the daemon restarts partway, this page picks up where it was.
        </p>
      )}

      {(state === 'done' || state === 'relaunch') && run?.outcome.kind === 'done' && sameCommit(run.to, view.build.commit) && (
        <div className="flex items-center gap-2.5 rounded-md bg-ok-tint px-4 py-3 text-sm" role="status">
          <Icon name="check" className="shrink-0 text-ok" />
          <span className="flex-1">
            <span className="font-medium">
              Updated to <Code>{short(run.to)}</Code>.
            </span>{' '}
            The daemon restarted on the new build.
          </span>
          <span className="text-2xs text-fg-3">took {took(run.elapsed_ms)}</span>
        </div>
      )}

      {state === 'relaunch' && (
        <div className="flex flex-wrap items-center gap-3.5 rounded-md border border-line bg-elevated px-4 py-3.5 text-sm">
          <div className="flex min-w-0 basis-56 flex-1 flex-col gap-0.5">
            <span className="font-medium">This window is still on an earlier build</span>
            <span className="text-xs text-fg-2">Relaunch to load the updated interface. Your agents keep running.</span>
          </div>
          <Button variant="primary" size="lg" icon="reload" onClick={relaunchDesktop}>
            Relaunch desktop
          </Button>
        </div>
      )}

      {state === 'done' && (
        <div className="flex items-center gap-2 px-0.5 text-sm text-fg-2">
          <Dot tone="idle" />
          <span>
            {inDesktop()
              ? 'No relaunch needed: this window already shows the new build.'
              : 'Reload other tabs to see the new web UI.'}
          </span>
        </div>
      )}

      {state === 'off' && availability?.kind === 'off' && (
        <div className="flex flex-col gap-2.5 rounded-md bg-info-tint px-4 py-3 text-sm">
          <span>
            <span className="font-medium">Updates are off for this build.</span>{' '}
            {view.update_source && availability.reason.kind === 'built_off_main' ? (
              'Enable updates from this branch above.'
            ) : (
              <Ticked text={offReason(availability.reason, branch)} />
            )}
          </span>
          {!view.update_source &&
            view.build.source &&
            availability.reason.kind !== 'debug_build' &&
            (branch === 'main' || availability.reason.kind === 'built_off_main') && (
              <>
                <span className="text-xs text-fg-2">
                  To turn them back on, install from a clean <Code>main</Code> in <Code>{view.build.source}</Code>:
                </span>
                <pre className="rounded-md border border-line bg-elevated px-3 py-2 font-mono text-xs text-fg-1">
                  git switch main && git pull && just install
                </pre>
              </>
            )}
        </div>
      )}

      {state === 'release' && availability?.kind === 'release' && (
        <>
          <div className="flex flex-wrap items-center gap-3 rounded-md border border-line bg-elevated px-4 py-3.5 text-sm">
            <div className="flex min-w-[240px] flex-1 flex-col gap-0.5">
              <span className="font-medium">
                <Code>{availability.tag}</Code> is out
              </span>
              <span className="text-2xs text-fg-3">you have v{view.build.version}</span>
            </div>
            <a
              className="inline-flex items-center gap-1.5 rounded-sm border border-transparent bg-accent px-2.5 py-1 text-xs font-medium text-on-accent hover:bg-accent-hover"
              href={availability.url}
              target="_blank"
              rel="noreferrer"
            >
              <Icon name="arrowUp" />
              Update
            </a>
          </div>
          <p className="text-2xs text-fg-3">
            Update opens the release: install it with its installer. Updating in place comes with signed releases.
          </p>
        </>
      )}

      {state === 'nightly' && availability?.kind === 'nightly' && (
        <>
          <Commits
            commits={availability.commits}
            ahead={availability.ahead}
            now={now}
            lead={
              <>
                The <Code>nightly</Code> release is
              </>
            }
          />
          <div className="flex flex-wrap items-center gap-3 rounded-md border border-line bg-elevated px-4 py-3.5 text-sm">
            <div className="flex min-w-[240px] flex-1 flex-col gap-0.5">
              <span className="font-medium">
                {availability.commits[0] ? (
                  <>
                    Nightly <Code>{short(availability.commits[0].hash)}</Code> is out
                  </>
                ) : (
                  'A newer nightly is out'
                )}
              </span>
              <span className="text-2xs text-fg-3">you have {short(view.build.commit)}</span>
            </div>
            <a
              className="inline-flex items-center gap-1.5 rounded-sm border border-transparent bg-accent px-2.5 py-1 text-xs font-medium text-on-accent hover:bg-accent-hover"
              href={availability.url}
              target="_blank"
              rel="noreferrer"
            >
              <Icon name="arrowUp" />
              Update
            </a>
          </div>
          <p className="text-2xs text-fg-3">
            Update opens the nightly release: install the build for this computer as you did this one. Updating in place comes
            with signed releases.
          </p>
        </>
      )}

      {availability?.kind === 'failed' && !inFlight(run) && (
        <p className="text-xs text-danger">
          Could not check: <Ticked text={availability.message} />
        </p>
      )}
      {error && <p className="text-xs text-danger">{error}</p>}
      <RestartDaemon disabled={inFlight(view.run) || busy !== undefined || (editing && !!view.update_source)} />
      <AgentCliSettings />
    </section>
  )
}

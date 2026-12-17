// Agents starting and steering sessions in a vendor's own cloud (ADR 0217): the card in the calling thread, and the
// card that asks the person to allow each call, whatever the thread's preset.
import { Link } from '@tanstack/react-router'
import { useState } from 'react'
import { api } from '../api'
import type { CloudCallView } from '../api.generated'
import type { CloudCall } from '../askCall'
import { cloudCallFor, cloudState, useCloudCalls } from '../cloudCalls'
import { useNow } from '../now'
import { projectName } from '../projects'
import { message } from '../query'
import { useShortcut } from '../shortcuts'
import { type ToolStep, duration } from '../transcript'
import { Button, Icon, Input, Kbd, Spinner, Tag, cx } from '../ui'
import { AgentMark } from './AgentMark'
import { Markdown } from './Markdown'

const VENDOR: Record<CloudCallView['vendor'], string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  google: 'Google',
  github: 'GitHub',
}

function where(call: CloudCallView): string {
  const repo = projectName(call.repo)
  return call.branch ? `${repo} at ${call.branch}` : repo
}

/** Who let it through. */
function approvedBy(call: CloudCallView): string | null {
  if (call.approval === 'unattended') return 'Went through without asking you, as this workspace allows'
  if (call.approval === 'person') return 'You allowed it'
  return null
}

/** Its repository, who let it through, and its page and thread. */
function CloudWhere({ call }: { call: CloudCallView }) {
  const approved = approvedBy(call)
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-fg-2">
      <span className="inline-flex items-center gap-1.5">
        <Icon name="branch" className="h-3 w-3" />
        {where(call)}
      </span>
      {approved && (
        <span className="inline-flex items-center gap-1.5">
          <Icon name="shieldCheck" className="h-3 w-3" />
          {approved}
        </span>
      )}
      <span className="ml-auto inline-flex flex-wrap items-center gap-3">
        {call.thread && (
          <Link
            to="/t/$id"
            params={{ id: call.thread }}
            className="inline-flex items-center gap-1 text-fg-1 hover:text-accent-fg max-md:min-h-11"
          >
            Open its thread
          </Link>
        )}
        {call.url && (
          <a
            href={call.url}
            target="_blank"
            rel="noreferrer"
            className="inline-flex items-center gap-1 text-fg-1 hover:text-accent-fg max-md:min-h-11"
          >
            Open on {VENDOR[call.vendor] === 'Anthropic' ? 'claude.ai' : VENDOR[call.vendor]}
            <Icon name="external" className="h-3 w-3" />
          </a>
        )}
      </span>
    </div>
  )
}

/** What it waits on or what came of it, in a line, under its text. */
function CloudNote({ call }: { call: CloudCallView }) {
  if (call.state === 'asking') return <p className="text-fg-2">Waits for you to allow it, below.</p>
  if (call.state === 'running' && call.kind === 'start' && !call.thread)
    return (
      <p className="text-fg-2">
        Running in the cloud. Its turns show here once its thread records, which needs the repository set up to record cloud
        sessions.
      </p>
    )
  if (call.state === 'refused' || call.state === 'failed') {
    const said = call.words ? ` You said: ${call.words}` : ''
    const held = call.usage_limit ? ` Silt holds calls to ${call.cloud_name} for an hour, for every agent.` : ''
    return (
      <p className={cx(call.state === 'failed' ? 'text-danger' : 'text-fg-2')}>
        {call.why ?? 'It ended.'}
        {said}
        {held}
      </p>
    )
  }
  return null
}

/**
 * A call that started or steered a cloud session (ADR 0217): one card led by the cloud's mark and name, opening to
 * where it runs, who let it through, what was asked, and the session's last turn.
 */
export function CloudCard({ step, thread, called }: { step: ToolStep; thread: string; called: CloudCall }) {
  const calls = useCloudCalls()
  const call = step.call!
  const made = cloudCallFor(calls, thread, call)
  const [open, setOpen] = useState(made?.state === 'ended' || made?.state === 'failed')
  const moving = made?.state === 'starting' || made?.state === 'running'
  const now = useNow(moving ? 1000 : 0)
  // Before the call is known, or for one the rules refused: what the call itself says.
  const refused = !made && step.result?.outcome?.failed
  const shown = made
    ? cloudState(made)
    : refused
      ? { label: 'not allowed', tone: 'neutral' as const }
      : step.result
        ? { label: 'sent', tone: 'accent' as const }
        : { label: 'starting', tone: 'accent' as const }
  const name = made?.cloud_name ?? 'Cloud session'
  const title = made?.title ?? called.title ?? called.text.split('\n')[0]
  const took = made ? duration(made.asked_ms, made.ended_ms ?? now) : null
  return (
    <div
      id={call.tool ? `task-${call.tool.id}` : undefined}
      data-testid="cloud-call"
      className="overflow-hidden rounded-md border border-line bg-elevated text-xs"
    >
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
        title={called.text}
        className={cx(
          'group/row flex w-full min-w-0 items-center gap-2 px-3 py-1.5 text-left max-md:min-h-11',
          open && 'border-b border-line-subtle',
        )}
      >
        <Icon name="chevronRight" className={cx('h-3 w-3 shrink-0 text-fg-2 transition-transform', open && 'rotate-90')} />
        {made?.state === 'starting' || (!made && !step.result) ? (
          <Spinner />
        ) : (
          <span className="text-fg-2">
            <AgentMark agent={made?.cloud ?? called.agent ?? 'claude'} name={name} className="h-3.5 w-3.5" />
          </span>
        )}
        <span className="max-w-[40%] shrink-0 truncate font-medium text-fg-1">{name}</span>
        <span className="shrink-0 text-fg-2 max-md:hidden">
          {made?.kind === 'send' || called.tool === 'silt_cloud_send' ? 'follow-up' : 'cloud session'}
        </span>
        <span className="min-w-0 flex-1 truncate text-fg-1 group-hover/row:text-accent-fg">{title}</span>
        {took && (
          <span className="shrink-0 font-mono text-fg-3 tabular-nums" data-volatile={moving || undefined}>
            {took}
          </span>
        )}
        <Tag tone={shown.tone} className="shrink-0">
          {shown.label}
        </Tag>
      </button>
      {open && (
        <div className="flex flex-col gap-2 px-3 py-2">
          {made && <CloudWhere call={made} />}
          <div className="flex flex-col gap-1">
            <span className="text-2xs text-fg-2">{called.tool === 'silt_cloud' ? 'Task' : 'Follow-up'}</span>
            <p className="border-l-2 border-line pl-3 text-sm whitespace-pre-wrap text-fg-1">{called.text}</p>
          </div>
          {made ? <CloudNote call={made} /> : refused && <p className="text-fg-2">{step.result?.text.trim()}</p>}
          {made?.report !== null && made?.report !== undefined && (
            <div className="flex flex-col gap-1">
              <span className="text-2xs text-fg-2">Its turn ended with</span>
              <div className="border-l-2 border-line pl-3 text-sm text-fg-1">
                {made.report.trim() ? <Markdown text={made.report} /> : <span className="text-fg-2">nothing said</span>}
              </div>
            </div>
          )}
        </div>
      )}
    </div>
  )
}

/** The person allows or refuses one cloud call, whatever the thread's preset. */
export function CloudPermissionCard({ call, first }: { call: CloudCallView; first: boolean }) {
  const [error, setError] = useState<string>()
  const [words, setWords] = useState('')
  const [answering, setAnswering] = useState(false)
  const answer = (allow: boolean) => {
    setError(undefined)
    setAnswering(true)
    api
      .answerCloudCall(call.id, allow, words.trim() || null)
      .catch((failure: unknown) => setError(message(failure)))
      .finally(() => setAnswering(false))
  }
  useShortcut('enter', 'Allow the cloud call', () => {
    if (first && !answering && !document.querySelector('dialog[open]')) answer(true)
  })
  const starts = call.kind === 'start'
  return (
    <div
      role="group"
      aria-label="cloud call"
      data-testid="cloud-permission"
      className="flex flex-col gap-2.5 rounded-md border border-warn bg-elevated px-3.5 py-3"
    >
      <span className="flex min-w-0 items-center gap-2 text-xs text-fg-2">
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />
        {starts
          ? `${call.caller_agent} asks to start a cloud session`
          : `${call.caller_agent} asks to send its cloud session a follow-up`}
      </span>
      <span className="flex min-w-0 items-center gap-2 text-sm font-medium text-fg-1">
        <AgentMark agent={call.cloud} name={call.cloud_name} className="h-4 w-4" />
        <span className="min-w-0 truncate">{call.cloud_name}</span>
        <span className="shrink-0 text-xs font-normal text-fg-2">in {VENDOR[call.vendor]}’s cloud</span>
      </span>
      <dl className="flex flex-col gap-1.5 text-xs">
        <div className="flex flex-col gap-0.5">
          <dt className="flex items-center gap-1.5 text-fg-2">
            <Icon name="branch" className="h-3 w-3 shrink-0 text-fg-3" />
            {starts ? 'Repository, from GitHub' : 'Session'}
          </dt>
          <dd className="text-fg-1 [overflow-wrap:anywhere]">
            {starts ? (
              where(call)
            ) : call.url ? (
              <a href={call.url} target="_blank" rel="noreferrer" className="text-accent-fg">
                {call.session}
              </a>
            ) : (
              call.session
            )}
          </dd>
        </div>
        <div className="flex flex-col gap-0.5">
          <dt className="flex items-center gap-1.5 text-fg-2">
            <Icon name="clock" className="h-3 w-3 shrink-0 text-fg-3" />
            It spends
          </dt>
          <dd className="text-fg-1">
            {call.plan.charAt(0).toUpperCase() + call.plan.slice(1)}
            {starts ? ', as a session of its own' : ''}
          </dd>
        </div>
      </dl>
      <pre className="max-h-64 overflow-y-auto rounded-sm border border-line bg-bg px-2.5 py-2 font-sans text-xs whitespace-pre-wrap text-fg-1 [overflow-wrap:anywhere]">
        {call.text}
      </pre>
      <p className="flex items-start gap-1.5 text-xs text-fg-2">
        <Icon name="shield" className="mt-px h-3 w-3 shrink-0 text-fg-3" />
        Silt asks you for every cloud call, whatever this thread’s permissions. Workspace settings can let them through
        unattended.
      </p>
      <label className="flex flex-col gap-1 text-xs">
        <span className="text-fg-2">Words for {call.caller_agent}, if you like</span>
        <Input
          value={words}
          onChange={(event) => setWords(event.target.value)}
          placeholder="Go ahead, or say what to do instead"
          onKeyDown={(event) => {
            if (event.key === 'Enter') {
              event.preventDefault()
              event.stopPropagation()
              answer(true)
            }
          }}
        />
      </label>
      <span className="flex flex-wrap gap-1.5">
        <Button
          variant="primary"
          disabled={answering}
          title={starts ? 'Starts this session once, with your own sign-in' : 'Sends this follow-up once'}
          onClick={() => answer(true)}
        >
          {starts ? 'Allow once' : 'Send it'}
          {first && <Kbd onAccent>⏎</Kbd>}
        </Button>
        <Button
          variant="secondary"
          disabled={answering}
          title={`Tells ${call.caller_agent} no, with your words`}
          onClick={() => answer(false)}
        >
          Refuse
        </Button>
      </span>
      {error && <span className="text-xs text-danger">{error}</span>}
    </div>
  )
}

/** The cloud calls of this thread waiting for the person, under its last turn. */
export function CloudAsks({ thread, first }: { thread: string; first: boolean }) {
  const asking = useCloudCalls().filter((call) => call.caller === thread && call.state === 'asking')
  return asking.map((call, index) => <CloudPermissionCard key={call.id} call={call} first={first && index === 0} />)
}

/** Above the composer: this thread's cloud sessions still running, each a link to its page. */
export function CloudStrip({ thread }: { thread: string }) {
  const running = useCloudCalls().filter(
    (call) => call.caller === thread && call.kind === 'start' && (call.state === 'starting' || call.state === 'running'),
  )
  const now = useNow(running.length > 0 ? 1000 : 0)
  if (running.length === 0) return null
  return (
    <section
      aria-label="cloud sessions still running"
      data-testid="running-cloud"
      className="flex flex-col gap-1 rounded-md border border-line bg-elevated px-3 py-1.5 text-xs"
    >
      <span className="text-2xs font-medium text-fg-2">In the cloud, beside the agent</span>
      {running.map((call) => (
        <a
          key={call.id}
          href={call.url ?? undefined}
          target="_blank"
          rel="noreferrer"
          className="flex min-w-0 items-center gap-2 text-fg-1 hover:text-accent-fg max-md:min-h-11"
        >
          {call.state === 'starting' ? <Spinner /> : <Icon name="cloud" className="h-3.5 w-3.5 shrink-0 text-fg-2" />}
          <span className="inline-flex max-w-[40%] shrink-0 items-center gap-1 truncate font-medium">
            <AgentMark agent={call.cloud} name={call.cloud_name} className="h-3 w-3" />
            {call.cloud_name}
          </span>
          <span className="min-w-0 flex-1 truncate">{call.title}</span>
          <span className="shrink-0 font-mono text-fg-3 tabular-nums" data-volatile>
            {duration(call.answered_ms ?? call.asked_ms, now) ?? '0s'}
          </span>
        </a>
      ))}
    </section>
  )
}

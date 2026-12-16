import { useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { type ReactNode, useState } from 'react'
import { api, type Effort, type ResearchRunView, type SourceScope, type SubQuestion, type WorkerView } from '../api'
import { keys, message } from '../query'
import { effortLabel, isResearchActive, scopeLabel, stageLabel } from '../research'
import { Button, Dot, Icon, Input, Pill, SectionLabel, Select, Spinner, Tag, buttonClass, cx, toast } from '../ui'

const STAGES = ['Plan', 'Investigate', 'Synthesize', 'Verify'] as const

/** How many of the stages are behind the run; one that failed or was stopped keeps those it got through. */
function stagesDone(run: ResearchRunView): number {
  switch (run.stage) {
    case 'scoping':
    case 'awaiting_plan':
      return 0
    case 'investigating':
      return 1
    case 'synthesizing':
      return 2
    case 'verifying':
      return 3
    case 'done':
      return 4
    case 'failed':
    case 'stopped': {
      if (run.report_artifact_id) return 3
      if (run.workers.length === 0) return 0
      return run.workers.every((worker) => worker.state === 'done') ? 2 : 1
    }
  }
}

/** What a worker reads and how it's kept to that; a local worker is offline only where Silt's sandbox holds it. */
function isolationBadge(
  isolation: WorkerView['isolation'],
  sandboxed: boolean,
): {
  label: string
  icon: 'shieldCheck' | 'shieldAlert' | 'lock' | 'folder'
  tone: string
} {
  switch (isolation) {
    case 'web_sandboxed':
      return { label: 'Web · sandboxed', icon: 'shieldCheck', tone: 'text-ok' }
    case 'web_unsandboxed':
      return { label: 'Web · no sandbox', icon: 'shieldAlert', tone: 'text-warn-fg' }
    case 'local_offline':
      return sandboxed
        ? { label: 'Your files · offline', icon: 'lock', tone: 'text-fg-2' }
        : { label: 'Your files', icon: 'folder', tone: 'text-fg-2' }
  }
}

/** Whose sign-in the run waits for: the agent of the thread that asked. */
function waitsOn(run: ResearchRunView): string {
  if (run.workers.some((worker) => worker.thread === run.sign_in_thread)) return run.worker_agent_name
  return run.stage === 'verifying' ? (run.verifier_agent_name ?? run.lead_agent_name) : run.lead_agent_name
}

function workerDotTone(state: WorkerView['state']): 'ok' | 'accent' | 'danger' | 'idle' {
  switch (state) {
    case 'done':
      return 'ok'
    case 'running':
      return 'accent'
    case 'failed':
      return 'danger'
    default:
      return 'idle'
  }
}

function workerSays(state: WorkerView['state']): string {
  switch (state) {
    case 'queued':
      return 'Waiting'
    case 'running':
      return 'Reading'
    case 'done':
      return 'Done'
    case 'failed':
      return 'Failed'
    case 'stopped':
      return 'Stopped'
  }
}

function formatDuration(startMs: number, endMs?: number | null): string {
  const elapsed = Math.max(0, (endMs ?? Date.now()) - startMs)
  const secs = Math.floor(elapsed / 1000)
  if (secs < 60) return `${secs}s`
  const mins = Math.floor(secs / 60)
  const rem = secs % 60
  return rem > 0 ? `${mins}m ${rem}s` : `${mins}m`
}

/** Runs `change`, a request that changes a run, and has the runs read again; a failure is said in a toast. */
function useRunChange(): [boolean, (change: () => Promise<unknown>) => void] {
  const queries = useQueryClient()
  const [busy, setBusy] = useState(false)
  const run = (change: () => Promise<unknown>) => {
    setBusy(true)
    change()
      .then(() => queries.invalidateQueries({ queryKey: keys.research }))
      .catch((failure: unknown) => toast(message(failure), 'danger'))
      .finally(() => setBusy(false))
  }
  return [busy, run]
}

const CARD = 'flex flex-col gap-3 rounded-md border bg-elevated px-3.5 py-3'
/** A row inside a card: outlined as well as filled, as the fill alone is the card's own in the dark theme. */
const ROW = 'rounded-md border border-line-subtle bg-surface-1'

/** A run's card at the end of its thread's conversation, in each state it goes through (ADR 0164). */
export function ResearchRunCard({
  run,
  onOpenArtifact,
}: {
  run: ResearchRunView
  onOpenArtifact?: (id: string, version?: number | null) => void
}) {
  if (run.stage === 'scoping') return <ScopingCard run={run} />
  if (run.stage === 'awaiting_plan') return <PlanApprovalCard run={run} onOpenArtifact={onOpenArtifact} />
  return <ProgressCard run={run} onOpenArtifact={onOpenArtifact} />
}

/** What the person asked, as the card's first lines: the conversation has no bubble for it. */
function Asked({ run, children }: { run: ResearchRunView; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <span className="flex items-center gap-2 text-xs text-fg-2">{children}</span>
      <h3 className="m-0 text-sm font-medium break-words text-fg-1">{run.plan?.refined_question || run.question}</h3>
    </div>
  )
}

/** A thread of the run to sign its agent in from, while one waits for that. */
function SignInWaits({ run }: { run: ResearchRunView }) {
  if (!run.sign_in_thread) return null
  const sandboxed = run.sandbox_available && !run.unisolated_web
  return (
    <div
      role="alert"
      data-testid="research-sign-in"
      className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md bg-warn-tint px-2.5 py-2 text-xs text-fg-1"
    >
      <span className="flex min-w-0 flex-1 basis-64 items-start gap-2">
        <Icon name="alert" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-warn-fg" />
        <span>
          {waitsOn(run)} needs signing in{sandboxed ? " inside Silt's sandbox, which hides the sign-in it has" : ''}. Its part of
          the run waits; one sign-in serves all of them.
        </span>
      </span>
      <Link to="/t/$id" params={{ id: run.sign_in_thread }} className={buttonClass('primary', 'sm')}>
        Sign in
      </Link>
    </div>
  )
}

function ScopingCard({ run }: { run: ResearchRunView }) {
  const [busy, change] = useRunChange()
  return (
    <section
      data-testid="research-scoping-card"
      aria-label="Drafting research plan"
      className={cx(CARD, run.sign_in_thread ? 'border-warn' : 'border-line')}
    >
      <div className="flex items-start justify-between gap-3">
        <Asked run={run}>
          <Spinner className="h-3.5 w-3.5 shrink-0 text-accent-fg" />
          Deep research · {run.lead_agent_name} is drafting a plan
        </Asked>
        <Button size="sm" className="shrink-0" disabled={busy} onClick={() => change(() => api.researchStop(run.id))}>
          Cancel
        </Button>
      </div>
      <p className="m-0 font-mono text-2xs text-fg-2">
        {effortLabel(run.effort)} · {run.sources_enabled.map(scopeLabel).join(', ')}
      </p>
      <SignInWaits run={run} />
    </section>
  )
}

function PlanApprovalCard({
  run,
  onOpenArtifact,
}: {
  run: ResearchRunView
  onOpenArtifact?: (id: string, version?: number | null) => void
}) {
  const [busy, change] = useRunChange()
  const [questions, setQuestions] = useState<SubQuestion[]>(() => run.plan?.sub_questions ?? [])
  const [effort, setEffort] = useState<Effort>(run.effort)
  const [maxParallel, setMaxParallel] = useState<number>(run.max_parallel || 4)
  const [newQ, setNewQ] = useState('')
  const [reviseNote, setReviseNote] = useState('')
  const [unisolated, setUnisolated] = useState(false)
  // Without a sandbox here, web workers run only if the person allows them outside it (ADR 0164).
  const noSandbox = run.sandbox_blocked || (!run.sandbox_available && run.sources_enabled.includes('web'))

  const approve = (localOnlyFallback = false) =>
    change(() =>
      api.researchApprove(run.id, {
        effort,
        max_parallel: maxParallel,
        sub_questions: questions,
        local_only_fallback: localOnlyFallback,
        allow_unisolated_web: unisolated && !localOnlyFallback,
      }),
    )

  const revise = () => {
    const note = reviseNote.trim()
    if (!note) return
    change(() => api.researchRevise(run.id, note).then(() => setReviseNote('')))
  }

  const addQuestion = () => {
    const trimmed = newQ.trim()
    if (!trimmed) return
    setQuestions([
      ...questions,
      {
        id: `q${questions.length + 1}`,
        question: trimmed,
        sources: run.sources_enabled as SourceScope[],
        counter_check: false,
        enabled: true,
        isolation: run.offline ? 'local_offline' : 'web_sandboxed',
      },
    ])
    setNewQ('')
  }

  const edit = (index: number, change: Partial<SubQuestion>) =>
    setQuestions(questions.map((each, at) => (at === index ? { ...each, ...change } : each)))
  const enabledCount = questions.filter((q) => q.enabled && q.question.trim()).length
  const related = run.plan?.related_reports ?? []

  return (
    <section data-testid="research-plan-card" aria-label="Research plan to approve" className={cx(CARD, 'border-warn')}>
      <Asked run={run}>
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />
        Deep research · plan to approve · nothing is investigated until you start it
      </Asked>
      {run.plan?.notes && <p className="m-0 text-xs text-fg-2">{run.plan.notes}</p>}
      <div className="flex flex-wrap items-center gap-1.5">
        <Pill>Plans and writes: {run.lead_agent_name}</Pill>
        <Pill>Investigates: {run.worker_agent_name}</Pill>
        {run.verifier_agent_name && effort !== 'quick' && <Pill>Checks: {run.verifier_agent_name}</Pill>}
      </div>

      {related.length > 0 && (
        <div className="flex flex-col gap-1.5 text-xs">
          <SectionLabel>Past reports on this</SectionLabel>
          {related.map((rel) => (
            <div key={rel.artifact_id} className={cx(ROW, 'flex items-center justify-between gap-2 px-2.5 py-1.5')}>
              <span className="truncate text-fg-1">{rel.title}</span>
              <span className="flex shrink-0 items-center gap-2 font-mono text-2xs text-fg-3">
                {rel.total_claims > 0 && (
                  <span>
                    {rel.verified_claims}/{rel.total_claims} verified
                  </span>
                )}
                {rel.thread === run.thread && onOpenArtifact ? (
                  <button
                    type="button"
                    className="text-accent-fg hover:underline"
                    onClick={() => onOpenArtifact(rel.artifact_id, null)}
                  >
                    Open
                  </button>
                ) : (
                  <Link to="/t/$id" params={{ id: rel.thread }} className="text-accent-fg hover:underline">
                    Open thread
                  </Link>
                )}
              </span>
            </div>
          ))}
        </div>
      )}

      {noSandbox && (
        <div
          role="alert"
          data-testid="research-sandbox-blocked"
          className="flex flex-col gap-2 rounded-md bg-warn-tint px-2.5 py-2 text-xs text-fg-1"
        >
          <div className="flex items-start gap-2">
            <Icon name="shieldAlert" className="mt-0.5 h-3.5 w-3.5 shrink-0 text-warn-fg" />
            <div>
              <p className="m-0 font-medium">This machine can't make Silt's sandbox, which web research runs in</p>
              <p className="m-0 mt-0.5 text-fg-2">
                {run.sandbox_required
                  ? "This workspace's rules, or the agent that started the run, keep web research in the sandbox."
                  : 'Leave the web out, or allow this one run outside it.'}{' '}
                <code className="font-mono">silt access doctor</code> says what the sandbox needs.
              </p>
            </div>
          </div>
          {!run.sandbox_required && (
            <label className="flex items-start gap-2 pl-5.5 text-fg-1">
              <input
                type="checkbox"
                aria-label="Run this research outside the sandbox"
                checked={unisolated}
                onChange={(event) => setUnisolated(event.target.checked)}
                className="mt-0.5 accent-[var(--accent)]"
              />
              <span>
                Run this research outside the sandbox
                <span className="block text-fg-2">
                  Its web workers, writer and checking agent would run as you, able to read your files, while they read untrusted
                  pages.
                </span>
              </span>
            </label>
          )}
          <span className="pl-5.5">
            <Button size="sm" disabled={busy} onClick={() => approve(true)}>
              Run with repo & attachments only
            </Button>
          </span>
        </div>
      )}

      <div className="flex flex-col gap-1.5">
        <SectionLabel aside={<span className="text-fg-3">{enabledCount} to investigate</span>}>Sub-questions</SectionLabel>
        <ul className="m-0 flex list-none flex-col gap-1 p-0">
          {questions.map((sq, idx) => (
            <li key={sq.id} className={cx(ROW, 'flex items-start gap-2 px-2.5 py-2 text-sm', !sq.enabled && 'opacity-55')}>
              <input
                type="checkbox"
                aria-label={`Include sub-question ${idx + 1}`}
                checked={sq.enabled}
                onChange={(event) => edit(idx, { enabled: event.target.checked })}
                className="mt-1 accent-[var(--accent)]"
              />
              <div className="flex min-w-0 flex-1 flex-col gap-1.5">
                <textarea
                  rows={1}
                  aria-label={`Sub-question ${idx + 1} text`}
                  value={sq.question}
                  onChange={(event) => edit(idx, { question: event.target.value })}
                  className="field-sizing-content w-full resize-none rounded-sm bg-transparent text-sm text-fg-1 focus:outline-none max-md:text-base"
                />
                <div className="flex flex-wrap items-center gap-1">
                  {sq.sources.map((scope) => (
                    <Tag key={scope}>{scopeLabel(scope)}</Tag>
                  ))}
                  {sq.counter_check && <Tag tone="warn">Looks for counter-evidence</Tag>}
                </div>
              </div>
              <button
                type="button"
                aria-label={`Remove sub-question ${idx + 1}`}
                title="Remove"
                onClick={() => setQuestions(questions.filter((_, at) => at !== idx))}
                className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sm text-fg-3 hover:bg-surface-2 hover:text-fg-1 max-md:h-11 max-md:w-11"
              >
                <Icon name="x" className="h-3.5 w-3.5" />
              </button>
            </li>
          ))}
        </ul>
        <div className="flex gap-1.5">
          <Input
            aria-label="Add a sub-question"
            placeholder="Add a sub-question"
            value={newQ}
            onChange={(event) => setNewQ(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault()
                addQuestion()
              }
            }}
            className="min-w-0 flex-1 text-sm"
          />
          <Button size="sm" disabled={!newQ.trim()} onClick={addQuestion}>
            Add
          </Button>
        </div>
      </div>

      <div className="flex gap-1.5">
        <Input
          aria-label="Ask to revise plan"
          placeholder="Or say what to change"
          value={reviseNote}
          onChange={(event) => setReviseNote(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && reviseNote.trim()) {
              event.preventDefault()
              revise()
            }
          }}
          className="min-w-0 flex-1 text-sm"
        />
        <Button size="sm" disabled={busy || !reviseNote.trim()} onClick={revise}>
          Revise plan
        </Button>
      </div>

      <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2 border-t border-line-subtle pt-3">
        <div className="flex flex-wrap items-center gap-3 text-xs text-fg-2">
          <label className="flex items-center gap-1.5">
            Effort
            <Select
              aria-label="Plan effort"
              className="text-xs"
              value={effort}
              onChange={(event) => setEffort(event.target.value as Effort)}
            >
              <option value="quick">Quick</option>
              <option value="standard">Standard</option>
              <option value="thorough">Thorough</option>
            </Select>
          </label>
          <label className="flex items-center gap-1.5">
            In parallel
            <Select
              aria-label="Parallel workers"
              className="text-xs"
              value={maxParallel}
              onChange={(event) => setMaxParallel(Number(event.target.value))}
            >
              {[1, 2, 3, 4, 6].map((n) => (
                <option key={n} value={n}>
                  {n} {n === 1 ? 'worker' : 'workers'}
                </option>
              ))}
            </Select>
          </label>
        </div>
        <div className="flex items-center gap-1.5">
          <Button disabled={busy} onClick={() => change(() => api.researchStop(run.id))}>
            Cancel
          </Button>
          <Button
            variant="primary"
            disabled={busy || enabledCount === 0 || (noSandbox && !unisolated)}
            title={noSandbox && !unisolated ? 'Choose above how to run without the sandbox' : undefined}
            onClick={() => approve(false)}
          >
            Start research
          </Button>
        </div>
      </div>
    </section>
  )
}

function ProgressCard({
  run,
  onOpenArtifact,
}: {
  run: ResearchRunView
  onOpenArtifact?: (id: string, version?: number | null) => void
}) {
  const [busy, change] = useRunChange()
  const [expandedWorker, setExpandedWorker] = useState<string | null>(null)
  const [showSources, setShowSources] = useState(false)
  const [steerNote, setSteerNote] = useState('')

  // Done, its report's own card says what it is: how the run went is a click away.
  const [unfolded, setUnfolded] = useState(false)
  const folded = run.stage === 'done' && !unfolded
  const currentStep = stagesDone(run)
  const active = isResearchActive(run.stage)
  const failedWorkers = run.workers.filter((w) => w.state === 'failed')
  const doneWorkers = run.workers.filter((w) => w.state === 'done')
  const unread = run.sources.filter((s) => s.status === 'blocked' || s.status === 'paywalled' || s.status === 'broken')
  const stalled = run.stage === 'investigating' && failedWorkers.length > 0
  // What the workers found outlives a writer that failed: the report can be written from it again.
  const writable = run.stage === 'failed' && doneWorkers.length > 0 && !run.report_artifact_id
  const checks = run.verification

  const sendSteer = () => {
    const note = steerNote.trim()
    if (!note) return
    change(() =>
      api.researchSteer(run.id, note).then(() => {
        setSteerNote('')
        toast('Sent to the workers still reading', 'ok')
      }),
    )
  }
  const retryFailed = () =>
    change(async () => {
      for (const worker of failedWorkers) await api.researchRetryWorker(run.id, worker.id)
    })

  return (
    <section
      data-testid="research-progress-card"
      data-stage={run.stage}
      aria-label={`Deep research: ${run.title}`}
      className={cx(CARD, run.stage === 'failed' ? 'border-danger' : run.sign_in_thread ? 'border-warn' : 'border-line')}
    >
      <div className="flex flex-wrap items-start justify-between gap-x-3 gap-y-2">
        <div className="flex min-w-0 flex-1 basis-64 flex-col gap-1">
          <span className="flex items-center gap-2 text-xs text-fg-2">
            {active ? (
              <Spinner className="h-3.5 w-3.5 shrink-0 text-accent-fg" />
            ) : (
              <Icon
                name={run.stage === 'done' ? 'compass' : run.stage === 'failed' ? 'alert' : 'stop'}
                className={cx(
                  'h-3.5 w-3.5 shrink-0',
                  run.stage === 'done' ? 'text-accent-fg' : run.stage === 'failed' ? 'text-danger' : 'text-fg-2',
                )}
              />
            )}
            Deep research · {stageLabel(run.stage)}
          </span>
          {run.stage !== 'done' && (
            <h3 className="m-0 text-sm font-medium break-words text-fg-1">
              {run.report_artifact_id ? run.title : run.plan?.refined_question || run.question}
            </h3>
          )}
          <p className="m-0 font-mono text-2xs text-fg-2">
            {effortLabel(run.effort)} · {formatDuration(run.started_ms, run.ended_ms)} · {run.sources.length}{' '}
            {run.sources.length === 1 ? 'source' : 'sources'} read
            {unread.length > 0 ? `, ${unread.length} more couldn't be` : ''}
          </p>
        </div>
        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {checks && checks.total_claims > 0 && (
            <Tag
              tone={checks.broken + checks.contradicted > 0 ? 'danger' : checks.verified < checks.total_claims ? 'warn' : 'ok'}
            >
              {checks.verified}/{checks.total_claims} verified
            </Tag>
          )}
          {run.stage === 'investigating' && (
            <Button
              size="sm"
              disabled={busy || doneWorkers.length === 0}
              title={
                doneWorkers.length === 0
                  ? 'Once a worker has finished'
                  : 'Stops the workers still reading and writes the report from what the others found'
              }
              onClick={() => change(() => api.researchSynthesize(run.id))}
            >
              Synthesize now
            </Button>
          )}
          {active && (
            <Button size="sm" disabled={busy} onClick={() => change(() => api.researchStop(run.id))}>
              Stop
            </Button>
          )}
          {run.report_artifact_id && onOpenArtifact && (
            <Button size="sm" variant="primary" onClick={() => onOpenArtifact(run.report_artifact_id!, run.report_version)}>
              Open report
            </Button>
          )}
        </div>
      </div>

      {run.stage === 'done' && (
        <button
          type="button"
          aria-expanded={unfolded}
          onClick={() => setUnfolded((was) => !was)}
          className="inline-flex items-center gap-1 self-start rounded-sm text-xs text-fg-2 hover:text-fg-1 max-md:min-h-11"
        >
          <Icon name="chevronDown" className={cx('h-3 w-3 transition-transform', !unfolded && '-rotate-90')} />
          How the run went
        </button>
      )}

      <ol aria-label="Research stages" hidden={folded} className={cx('m-0 list-none grid-cols-4 gap-1 p-0', !folded && 'grid')}>
        {STAGES.map((label, idx) => {
          const completed = currentStep > idx
          const current = currentStep === idx && active
          return (
            <li
              key={label}
              aria-current={current ? 'step' : undefined}
              className={cx(
                'flex min-w-0 items-center gap-1.5 border-t-2 pt-1.5 text-2xs',
                completed ? 'border-ok text-fg-1' : current ? 'border-accent font-medium text-fg-1' : 'border-line text-fg-3',
              )}
            >
              {completed && <Icon name="check" className="h-3 w-3 shrink-0 text-ok" />}
              <span className="truncate">{label}</span>
            </li>
          )
        })}
      </ol>

      <SignInWaits run={run} />

      {run.error && (
        <div
          role="alert"
          className={cx(
            'flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md px-2.5 py-2 text-xs text-fg-1',
            run.stage === 'failed' ? 'bg-danger-tint' : 'bg-warn-tint',
          )}
        >
          <span className="flex min-w-0 flex-1 basis-64 items-start gap-2">
            <Icon
              name="alert"
              className={cx('mt-0.5 h-3.5 w-3.5 shrink-0', run.stage === 'failed' ? 'text-danger' : 'text-warn-fg')}
            />
            <span className="break-words">{run.error}</span>
          </span>
          {writable && (
            <Button size="sm" variant="primary" disabled={busy} onClick={() => change(() => api.researchSynthesize(run.id))}>
              Write the report again
            </Button>
          )}
          {stalled && (
            <span className="flex flex-wrap gap-1.5">
              <Button size="sm" variant="primary" disabled={busy} onClick={retryFailed}>
                Retry {failedWorkers.length === 1 ? 'it' : `the ${failedWorkers.length} that failed`}
              </Button>
              {doneWorkers.length > 0 && (
                <Button size="sm" disabled={busy} onClick={() => change(() => api.researchSynthesize(run.id))}>
                  Write the report from the other {doneWorkers.length}
                </Button>
              )}
            </span>
          )}
        </div>
      )}

      {run.workers.length > 0 && !folded && (
        <ul aria-label="Workers" className="m-0 flex list-none flex-col gap-1 p-0">
          {run.workers.map((worker) => {
            const iso = isolationBadge(worker.isolation, run.sandbox_available)
            const open = expandedWorker === worker.id
            return (
              <li key={worker.id} className={cx(ROW, 'overflow-hidden')}>
                <div className="flex items-start gap-2.5 px-2.5 py-1.5 text-xs">
                  <Dot tone={workerDotTone(worker.state)} label={workerSays(worker.state)} className="mt-1.5" />
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <button
                      type="button"
                      aria-expanded={worker.brief ? open : undefined}
                      disabled={!worker.brief}
                      title={worker.brief ? 'What it found' : undefined}
                      onClick={() => setExpandedWorker(open ? null : worker.id)}
                      className="min-w-0 text-left text-fg-1 enabled:hover:text-accent-fg"
                    >
                      <span className={cx(!open && 'line-clamp-2')}>{worker.question}</span>
                    </button>
                    <span className="font-mono text-2xs text-fg-3">
                      <span className={cx('whitespace-nowrap', iso.tone)}>
                        <Icon name={iso.icon} className="mr-1 inline h-3 w-3 align-[-2px]" />
                        {iso.label}
                      </span>
                      {` · ${worker.agent_name}`}
                      {worker.isolation !== 'local_offline' &&
                        ` · ${worker.sources_count} ${worker.sources_count === 1 ? 'page' : 'pages'}`}
                      {worker.started_ms ? ` · ${formatDuration(worker.started_ms, worker.ended_ms)}` : ''}
                      {worker.counter_check && ' · looks for counter-evidence'}
                    </span>
                  </div>
                  {worker.thread && (
                    <Link
                      to="/t/$id"
                      params={{ id: worker.thread }}
                      title="Open this worker's own thread"
                      className="shrink-0 text-xs text-accent-fg hover:underline max-md:py-2"
                    >
                      Open thread
                    </Link>
                  )}
                  {(worker.state === 'failed' || worker.state === 'stopped') && run.stage === 'investigating' && (
                    <Button size="sm" disabled={busy} onClick={() => change(() => api.researchRetryWorker(run.id, worker.id))}>
                      Retry
                    </Button>
                  )}
                </div>
                {worker.why && worker.state === 'failed' && (
                  <p className="m-0 border-t border-line-subtle px-2.5 py-1.5 text-2xs break-words text-danger">{worker.why}</p>
                )}
                {open && worker.brief && (
                  <pre className="m-0 max-h-56 overflow-auto border-t border-line-subtle px-2.5 py-2 font-sans text-xs leading-relaxed whitespace-pre-wrap text-fg-2">
                    {worker.brief}
                  </pre>
                )}
              </li>
            )
          })}
        </ul>
      )}

      {run.stage === 'investigating' && (
        <div className="flex gap-1.5">
          <Input
            aria-label="Steer investigation"
            placeholder="Tell the workers what to look for, or to leave out"
            value={steerNote}
            onChange={(event) => setSteerNote(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter' && steerNote.trim()) {
                event.preventDefault()
                sendSteer()
              }
            }}
            className="min-w-0 flex-1 text-sm"
          />
          <Button size="sm" disabled={busy || !steerNote.trim()} onClick={sendSteer}>
            Steer
          </Button>
        </div>
      )}

      {run.sources.length > 0 && !folded && (
        <div>
          <button
            type="button"
            aria-expanded={showSources}
            onClick={() => setShowSources((was) => !was)}
            className="inline-flex items-center gap-1 rounded-sm text-xs text-fg-2 hover:text-fg-1 max-md:min-h-11"
          >
            <Icon name="chevronDown" className={cx('h-3 w-3 transition-transform', !showSources && '-rotate-90')} />
            Sources read ({run.sources.length})
          </button>
          {showSources && (
            <ul aria-label="Sources read" className="m-0 mt-1.5 flex max-h-60 list-none flex-col overflow-auto p-0 text-xs">
              {run.sources.map((src) => (
                <li key={src.id} className="flex items-center gap-2 border-t border-line-subtle py-1 first:border-t-0">
                  <span className="w-7 shrink-0 font-mono text-2xs text-fg-3">{src.id}</span>
                  <span className="shrink-0 text-fg-1">{src.domain}</span>
                  <span className="min-w-0 flex-1 truncate text-fg-2">{src.title || src.url}</span>
                  {src.status !== 'ok' && (
                    <Tag tone={src.status === 'broken' ? 'danger' : 'warn'}>
                      {src.status}
                      {src.http_status ? ` ${src.http_status}` : ''}
                    </Tag>
                  )}
                  {src.url.startsWith('http') && (
                    <a
                      href={src.url}
                      target="_blank"
                      rel="noreferrer"
                      className="shrink-0 text-fg-3 hover:text-accent-fg"
                      aria-label={`Open ${src.domain}`}
                    >
                      <Icon name="external" className="h-3.5 w-3.5" />
                    </a>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  )
}

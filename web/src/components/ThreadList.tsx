import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useVirtualizer } from '@tanstack/react-virtual'
import { memo, useContext, useEffect, useMemo, useRef, useState } from 'react'
import { api, short, type MrSummary, type ThreadSummary } from '../api'
import { useTopic } from '../bus'
import { useNow } from '../now'
import { projectName, projects } from '../projects'
import { keys, message } from '../query'
import { needsYou } from '../sections'
import { MainScroll } from '../scroll'
import { hosted } from '../served'
import { inBackground, inProgress, threadWhere } from '../threadLook'
import { ago } from '../time'
import { Avatar, EmptyState, Icon, Input, Skeleton, Tabs, Tag, type Tone, buttonClass, cx } from '../ui'
import { inWorkspace, useWorkspace } from '../workspace'
import { observeRect, observedSize, windowRect } from '../virtualRows'
import { Page } from './Page'
import { allLabelOptions, matchesLabelFilters } from '../threadLabels'
import { ThreadActions } from './RowActions'
import { useRowActions } from './useRowActions'
import { LabelFilterPopover, ThreadLabelChip, ThreadLabelChips } from './ThreadLabels'
import { ThreadMark } from './ThreadMark'

type Filter = 'all' | 'needs_you' | 'working' | 'mine' | 'shared' | 'elsewhere'

type Sort = 'title' | 'last'

const working = inProgress

/** A thread's state as a pill, in words; amber only for what waits on the person. */
function threadState(
  thread: ThreadSummary,
  fromIt: MrSummary | undefined,
  recovered: boolean,
): { label: string; tone: Tone } | null {
  if (recovered) return { label: 'Recovered: review it', tone: 'accent' }
  switch (thread.agent_state) {
    case 'awaiting_permission':
      return { label: 'Waiting on you', tone: 'accent' }
    case 'awaiting_input':
      return { label: 'Plan to approve', tone: 'accent' }
    case 'error':
      return { label: 'Stopped', tone: 'danger' }
    case 'working':
    case 'starting':
      if (thread.cloud_agent === 'codex') return { label: 'Working in Codex Cloud', tone: 'ok' }
      return { label: thread.terminal ? 'Working in a terminal' : 'Working', tone: 'ok' }
  }
  if (inBackground(thread)) return { label: 'In the background', tone: 'ok' }
  if (thread.review) return { label: 'Review requested', tone: 'accent' }
  if (fromIt) return { label: 'MR open', tone: 'info' }
  if (thread.merged) return { label: 'Merged', tone: 'neutral' }
  if (thread.mine.settled) return { label: 'Settled', tone: 'neutral' }
  return null
}

/** Where its work is, in a word: here, on the server, or on another device. */
function machine(thread: ThreadSummary): string {
  if (thread.location === 'remote') return 'server'
  if (thread.location === 'moved') return 'another device'
  return threadWhere(thread).label.startsWith('Here') ? 'here' : threadWhere(thread).label
}

const ThreadRow = memo(function ThreadRow({
  thread,
  now,
  into,
  fromIt,
  recovered,
  depth,
  index,
  measure,
  activeLabels,
  onToggleLabel,
}: {
  thread: ThreadSummary
  now: number
  /** An open merge request into it. */
  into: MrSummary | undefined
  /** An open merge request from it. */
  fromIt: MrSummary | undefined
  /** It holds this machine's work after its copy differed from the server's (ADR 0009). */
  recovered: boolean
  /** How many forks deep under a thread also listed. */
  depth: number
  /** Its place in the list, which the virtualizer measures it by. */
  index: number
  measure: (row: HTMLTableRowElement | null) => void
  activeLabels: string[]
  onToggleLabel: (spec: string) => void
}) {
  const state = threadState(thread, fromIt, recovered)
  const to = recovered ? ('/t/$id/reconcile' as const) : ('/t/$id' as const)
  const mr = into ?? fromIt
  const actions = useRowActions()
  return (
    <tr
      {...actions.handlers}
      data-index={index}
      ref={measure}
      className={cx(
        'group relative border-b border-line-subtle hover:bg-surface-1 [-webkit-touch-callout:none] pointer-coarse:select-none',
        (into || recovered) && 'bg-accent-tint hover:bg-accent-tint',
      )}
    >
      <td className="py-1.5 pr-3 pl-3">
        <span className="flex min-w-0 items-center gap-2" style={{ paddingLeft: depth * 18 }}>
          {depth > 0 && (
            <span aria-hidden="true" className="-mt-3 h-3.5 w-2.5 shrink-0 rounded-bl-sm border-b border-l border-line-strong" />
          )}
          {thread.forked_from ? (
            <Icon name="fork" label="Fork" className="h-3.5 w-3.5 shrink-0 text-fg-2" />
          ) : (
            <ThreadMark thread={thread} />
          )}
          <span className="flex min-w-0 flex-col">
            <Link to={to} params={{ id: thread.id }} className="truncate after:absolute after:inset-0">
              {thread.title ?? 'Untitled thread'}
            </Link>
            <span className="relative truncate font-mono text-2xs text-fg-3">
              <Link to="/t/$id" params={{ id: thread.id }} className="hover:text-fg-1" data-volatile>
                {short(thread.id)}
              </Link>
              {thread.forked_from && (
                <>
                  {' · fork of '}
                  <span data-volatile>{short(thread.forked_from)}</span>
                </>
              )}
              {` · ${thread.messages} ${thread.messages === 1 ? 'message' : 'messages'} · ${thread.edits} ${thread.edits === 1 ? 'edit' : 'edits'}`}
            </span>
            <ThreadLabelChips labels={thread.labels} limit={3} active={activeLabels} onToggle={onToggleLabel} className="mt-1" />
          </span>
        </span>
      </td>
      <td className="px-3 whitespace-nowrap">
        {state ? (
          <Tag tone={state.tone} className="font-sans">
            {state.label}
          </Tag>
        ) : (
          <span className="text-fg-3">—</span>
        )}
      </td>
      <td className="px-3 whitespace-nowrap text-fg-2 max-md:hidden">{thread.agent ?? '—'}</td>
      <td className="px-3 whitespace-nowrap text-fg-2 max-lg:hidden">{machine(thread)}</td>
      <td className="px-3 max-lg:hidden">
        {thread.collaborators.length > 0 ? (
          <span
            className="flex items-center gap-1.5 whitespace-nowrap text-fg-2"
            title={`Shared with ${thread.collaborators.join(', ')}`}
          >
            <Avatar name={thread.collaborators[0]!} size={16} />
            {thread.collaborators.join(', ')}
          </span>
        ) : (
          <span className="text-fg-3">—</span>
        )}
      </td>
      <td className="px-3 max-md:hidden">
        {mr ? (
          <Link
            to="/mr/$id"
            params={{ id: mr.id }}
            className="relative z-10 flex min-w-0 items-center gap-1.5 text-xs text-fg-2 hover:text-fg-1"
          >
            <Icon name="merge" className="h-3.5 w-3.5 shrink-0" />
            <span className="truncate">{into ? 'into this' : mr.title}</span>
          </Link>
        ) : (
          <span className="text-fg-3">—</span>
        )}
      </td>
      <td className="pr-3 pl-3 text-right font-mono text-2xs whitespace-nowrap text-fg-3">
        <span data-volatile>{ago(thread.last_ms, now)}</span>
        <ThreadActions thread={thread} title={thread.title ?? 'Untitled thread'} actions={actions} />
      </td>
    </tr>
  )
})

/** Each fork right after the thread it came from, when that is in the list too, with how deep it sits. */
function forksUnderSources(
  threads: ThreadSummary[],
  order: (a: ThreadSummary, b: ThreadSummary) => number,
): [ThreadSummary, number][] {
  const listed = new Set(threads.map((thread) => thread.id))
  const forksOf = new Map<string, ThreadSummary[]>()
  for (const thread of [...threads].sort(order)) {
    if (!thread.forked_from || !listed.has(thread.forked_from)) continue
    const forks = forksOf.get(thread.forked_from)
    if (forks) forks.push(thread)
    else forksOf.set(thread.forked_from, [thread])
  }
  const out: [ThreadSummary, number][] = []
  const add = (thread: ThreadSummary, depth: number) => {
    out.push([thread, depth])
    for (const fork of forksOf.get(thread.id) ?? []) add(fork, depth + 1)
  }
  for (const thread of [...threads].sort(order)) if (!thread.forked_from || !listed.has(thread.forked_from)) add(thread, 0)
  return out
}

/** One line of the table: a project's heading, or one of its threads. */
type Line =
  | { kind: 'project'; repo: string; inRepo: ThreadSummary[] }
  | { kind: 'thread'; repo: string; thread: ThreadSummary; depth: number }

const lineKey = (line: Line) => (line.kind === 'project' ? `project:${line.repo}` : line.thread.id)

/** A column heading that sorts the table by it. */
function SortHeading({
  id,
  sort,
  descending,
  onSort,
  children,
  className,
}: {
  id: Sort
  sort: Sort
  descending: boolean
  onSort: (id: Sort) => void
  children: string
  className?: string
}) {
  const current = sort === id
  return (
    <th scope="col" aria-sort={current ? (descending ? 'descending' : 'ascending') : 'none'} className={className}>
      <button
        type="button"
        onClick={() => onSort(id)}
        className="inline-flex items-center gap-1 tracking-[0.06em] whitespace-nowrap uppercase hover:text-fg-1"
      >
        {children}
        {current && <span aria-hidden="true">{descending ? '↓' : '↑'}</span>}
      </button>
    </th>
  )
}

const HEADING = 'px-3 pb-2 text-left font-mono text-2xs font-normal tracking-[0.06em] text-fg-2 uppercase'

/** All threads (ADR 0044, the UI review): one table, by project, with what each thread is at in columns and its forks under it. */
export function ThreadList() {
  useTopic('threads')
  useTopic('mrs')
  const now = useNow()
  const threads = useQuery({ queryKey: keys.threads, queryFn: api.threads })
  const mrs = useQuery({ queryKey: keys.mrs, queryFn: api.mergeRequests })
  const status = useQuery({ queryKey: keys.status, queryFn: api.status })
  const named = useQuery({ queryKey: keys.projects, queryFn: api.projects })
  const nameOf = (repo: string) => named.data?.find((project) => project.repo === repo)?.name ?? projectName(repo)
  const [filter, setFilter] = useState<Filter>('all')
  const [text, setText] = useState('')
  const [selectedLabels, setSelectedLabels] = useState<string[]>([])
  const [sort, setSort] = useState<Sort>('last')
  const [descending, setDescending] = useState(true)
  const workspace = useWorkspace()
  const me = status.data?.servers?.[0]?.user ?? ''
  const all = useMemo(() => (threads.data ?? []).filter((thread) => inWorkspace(thread, workspace)), [threads.data, workspace])
  const labelOptions = useMemo(() => allLabelOptions(all), [all])
  const toggleLabel = (spec: string) =>
    setSelectedLabels((prev) => (prev.includes(spec) ? prev.filter((item) => item !== spec) : [...prev, spec]))
  const addLabel = (spec: string) => setSelectedLabels((prev) => (prev.includes(spec) ? prev : [...prev, spec]))
  const clearLabels = () => setSelectedLabels([])
  const matches = useMemo(() => matchers(me), [me])
  const count = (id: Filter, label: string, accent = false) => ({
    id,
    label: (
      <>
        {label}
        {threads.isSuccess && (
          <span className={cx('font-mono font-normal', accent ? 'text-accent-fg' : 'text-fg-2')}>
            {all.filter(matches[id]).length}
          </span>
        )}
      </>
    ),
  })
  const filters = [
    count('all', 'All'),
    count('needs_you', 'Needs you', all.some(needsYou)),
    count('working', 'Working'),
    { id: 'mine' as const, label: 'Mine' },
    { id: 'shared' as const, label: 'Shared with me' },
    { id: 'elsewhere' as const, label: 'On other devices' },
  ]
  const wanted = text.trim().toLowerCase()
  const lines = useMemo(() => {
    const filtered = all.filter((thread) => {
      if (!matches[filter](thread)) return false
      if (!matchesLabelFilters(thread.labels, selectedLabels)) return false
      if (!wanted) return true
      if ((thread.title ?? '').toLowerCase().includes(wanted) || thread.id.includes(wanted)) return true
      return Object.entries(thread.labels ?? {}).some(([k, v]) => `${k}=${v}`.toLowerCase().includes(wanted))
    })
    const order = (a: ThreadSummary, b: ThreadSummary) => {
      const by = sort === 'title' ? (a.title ?? '').localeCompare(b.title ?? '') : a.last_ms - b.last_ms
      return descending ? -by : by
    }
    return projects(filtered).flatMap(([repo, inRepo]): Line[] => [
      { kind: 'project', repo, inRepo },
      ...forksUnderSources(inRepo, order).map(([thread, depth]): Line => ({ kind: 'thread', repo, thread, depth })),
    ])
  }, [all, matches, filter, selectedLabels, wanted, sort, descending])
  const onSort = (id: Sort) => {
    if (id === sort) setDescending(!descending)
    else {
      setSort(id)
      setDescending(id === 'last')
    }
  }
  return (
    <Page
      flush
      label="threads"
      title="All threads"
      meta={
        <span className="font-sans">
          <Tabs label="which threads" tabs={filters} value={filter} onChange={setFilter} />
        </span>
      }
      actions={
        <>
          {(labelOptions.length > 0 || selectedLabels.length > 0) && (
            <LabelFilterPopover
              options={labelOptions}
              selected={selectedLabels}
              onToggle={toggleLabel}
              onAdd={addLabel}
              onClear={clearLabels}
            />
          )}
          <Input
            aria-label="filter threads"
            placeholder="Filter threads"
            value={text}
            onChange={(event) => setText(event.target.value)}
            className="w-48 max-md:hidden"
          />
          <Link to="/graph" className={buttonClass('ghost')}>
            <Icon name="fork" />
            Graph
          </Link>
          {!hosted() && (
            <Link to="/new" className={buttonClass('primary')}>
              <Icon name="plus" />
              New thread
            </Link>
          )}
        </>
      }
    >
      <div data-testid="threads" className="w-full overflow-x-auto px-4 py-4 md:pr-6 md:pl-5">
        {selectedLabels.length > 0 && (
          <div
            aria-label="Active label filters"
            className="mb-3 flex flex-wrap items-center gap-1.5 rounded-sm border border-line-subtle bg-surface-1 px-3 py-1.5 text-xs text-fg-2"
          >
            <span>Filtered by</span>
            {selectedLabels.map((spec) => {
              const eq = spec.indexOf('=')
              const key = eq === -1 ? spec : spec.slice(0, eq)
              const value = eq === -1 ? undefined : spec.slice(eq + 1)
              return (
                <ThreadLabelChip key={spec} labelKey={key} value={value} active removable onClick={() => toggleLabel(spec)} />
              )
            })}
            <button
              type="button"
              onClick={clearLabels}
              className="ml-auto text-xs text-fg-2 underline-offset-2 hover:text-fg-1 hover:underline"
            >
              Clear
            </button>
          </div>
        )}
        {threads.error && <p className="py-3 text-danger">{message(threads.error)}</p>}
        {threads.isPending && <Skeleton className="mt-3 h-24" />}
        {threads.isSuccess && lines.length === 0 && (
          <EmptyState title={all.length === 0 ? 'Start a thread, or record one' : 'No thread matches'}>
            {all.length === 0 ? (
              <>
                Run <code className="font-mono">silt claude</code> in a repository, or start an agent from New thread.
              </>
            ) : selectedLabels.length > 0 ? (
              <button type="button" onClick={clearLabels} className="text-accent-fg underline-offset-2 hover:underline">
                Clear label filters
              </button>
            ) : (
              'Try another filter.'
            )}
          </EmptyState>
        )}
        {lines.length > 0 && (
          <table className="w-full table-fixed border-collapse text-sm">
            <colgroup>
              <col />
              <col className="w-36" />
              <col className="w-24 max-md:hidden" />
              <col className="w-28 max-lg:hidden" />
              <col className="w-32 max-lg:hidden" />
              <col className="w-52 max-md:hidden" />
              <col className="w-32" />
            </colgroup>
            <thead className="border-b border-line">
              <tr>
                <SortHeading id="title" sort={sort} descending={descending} onSort={onSort} className={HEADING}>
                  Thread
                </SortHeading>
                <th scope="col" className={HEADING}>
                  State
                </th>
                <th scope="col" className={cx(HEADING, 'max-md:hidden')}>
                  Agent
                </th>
                <th scope="col" className={cx(HEADING, 'max-lg:hidden')}>
                  Machine
                </th>
                <th scope="col" className={cx(HEADING, 'max-lg:hidden')}>
                  Shared
                </th>
                <th scope="col" className={cx(HEADING, 'max-md:hidden')}>
                  Merge request
                </th>
                <SortHeading id="last" sort={sort} descending={descending} onSort={onSort} className={cx(HEADING, 'text-right')}>
                  Last activity
                </SortHeading>
              </tr>
            </thead>
            <Lines
              lines={lines}
              now={now}
              nameOf={nameOf}
              mrs={mrs.data}
              recoveries={status.data?.recoveries}
              activeLabels={selectedLabels}
              onToggleLabel={toggleLabel}
            />
          </table>
        )}
      </div>
    </Page>
  )
}

function matchers(me: string): Record<Filter, (thread: ThreadSummary) => boolean> {
  return {
    all: () => true,
    needs_you: needsYou,
    working,
    mine: (thread) => thread.owner === '' || thread.owner === me,
    shared: (thread) => thread.owner !== '' && thread.owner !== me,
    elsewhere: (thread) => thread.location !== 'here',
  }
}

/**
 * The table's body, only the lines in view and a few either side, so a list of thousands draws as fast as one of
 * fifty. Each project keeps a `tbody` of its own, named for it, holding those of its lines drawn.
 */
function Lines({
  lines,
  now,
  nameOf,
  mrs,
  recoveries,
  activeLabels,
  onToggleLabel,
}: {
  lines: Line[]
  now: number
  nameOf: (repo: string) => string
  mrs: MrSummary[] | undefined
  recoveries: { recovery: string }[] | undefined
  activeLabels: string[]
  onToggleLabel: (spec: string) => void
}) {
  const scroll = useContext(MainScroll)
  const top = useRef<HTMLTableSectionElement>(null)
  // Where the list starts in the column that scrolls, which only a resize moves. Measured once the browser has laid it
  // out, and only after the column's ref is set, which happens after this list's own layout effects on a first load.
  const [margin, setMargin] = useState(0)
  useEffect(() => {
    const scroller = scroll.current
    const start = top.current
    if (!scroller || !start) return
    const measure = () => setMargin(start.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop)
    if (typeof ResizeObserver === 'undefined') return measure()
    const observer = new ResizeObserver(measure)
    observer.observe(scroller)
    return () => observer.disconnect()
  }, [scroll])
  const virtual = useVirtualizer({
    count: lines.length,
    getScrollElement: () => scroll.current,
    getItemKey: (index) => lineKey(lines[index]!),
    estimateSize: (index) => {
      const line = lines[index]!
      if (line.kind === 'project') return 36
      return line.thread.labels && Object.keys(line.thread.labels).length > 0 ? 68 : 49
    },
    overscan: 12,
    scrollMargin: margin,
    initialRect: windowRect(),
    measureElement: observedSize,
    observeElementRect: observeRect,
  })
  const { into, fromIt, recovered } = useMemo(() => {
    const into = new Map<string, MrSummary>()
    const fromIt = new Map<string, MrSummary>()
    for (const mr of mrs ?? []) {
      if (mr.status !== 'open') continue
      if (!into.has(mr.target)) into.set(mr.target, mr)
      if (!fromIt.has(mr.fork)) fromIt.set(mr.fork, mr)
    }
    return { into, fromIt, recovered: new Set((recoveries ?? []).map((recovery) => recovery.recovery)) }
  }, [mrs, recoveries])
  const items = virtual.getVirtualItems()
  const before = items.length > 0 ? items[0]!.start - margin : 0
  const after = items.length > 0 ? virtual.getTotalSize() - (items.at(-1)!.end - margin) : 0
  const groups: { repo: string; drawn: { line: Line; index: number }[] }[] = []
  for (const item of items) {
    const line = lines[item.index]!
    const group = groups.at(-1)
    if (group?.repo === line.repo) group.drawn.push({ line, index: item.index })
    else groups.push({ repo: line.repo, drawn: [{ line, index: item.index }] })
  }
  return (
    <>
      <tbody ref={top} aria-hidden="true">
        {before > 0 && (
          <tr>
            <td colSpan={7} className="p-0" style={{ height: before }} />
          </tr>
        )}
      </tbody>
      {groups.map(({ repo, drawn }) => (
        <tbody key={repo} aria-label={`${nameOf(repo)} threads`}>
          {drawn.map(({ line, index }) =>
            line.kind === 'project' ? (
              <tr key={lineKey(line)} data-index={index} ref={virtual.measureElement}>
                <th colSpan={7} scope="rowgroup" className="px-3 pt-3 pb-1 text-left font-normal">
                  <span className="flex items-baseline gap-2">
                    <span className="font-mono font-medium text-fg-1">{nameOf(repo)}</span>
                    <span className="font-mono text-2xs text-fg-3">
                      {line.inRepo.length} {line.inRepo.length === 1 ? 'thread' : 'threads'} ·{' '}
                      {line.inRepo.filter(working).length} working
                    </span>
                  </span>
                </th>
              </tr>
            ) : (
              <ThreadRow
                key={lineKey(line)}
                thread={line.thread}
                now={now}
                into={into.get(line.thread.id)}
                fromIt={fromIt.get(line.thread.id)}
                depth={line.depth}
                recovered={recovered.has(line.thread.id)}
                index={index}
                measure={virtual.measureElement}
                activeLabels={activeLabels}
                onToggleLabel={onToggleLabel}
              />
            ),
          )}
        </tbody>
      ))}
      {after > 0 && (
        <tbody aria-hidden="true">
          <tr>
            <td colSpan={7} className="p-0" style={{ height: after }} />
          </tr>
        </tbody>
      )}
    </>
  )
}

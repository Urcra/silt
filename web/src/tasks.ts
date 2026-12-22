// Work an agent started that runs beside its turn, subagents and commands
// left in the background, as everything a thread's history said of it.

import { createContext } from 'react'
import type { HistoryEntry, TaskView } from './api'
import type { MenuItem } from './ui'

export interface TaskState {
  /** The tool call that started it, when the history says. */
  call: string | null
  /** The agent's ids for it. */
  ids: string[]
  kind: 'subagent' | 'background' | null
  /** `running`, `completed`, `failed`, `stopped`, or `ignored` when the person had Silt stop counting it as running. */
  status: string
  /** A subagent's transcript, by the name its entries' `side` gives. */
  side: string | null
  /** The subagent that started it, by its transcript's name; none when the thread's own agent did. */
  inside: string | null
  summary: string | null
  /** When its call was made, else its first news. */
  started_ms: number
  ended_ms: number | null
  /** For a subagent set running again, as Claude's `SendMessage` does a finished one: the call that first started it. */
  resumes: HistoryEntry | null
}

export interface Tasks {
  /** By the call that started each. */
  byCall: Map<string, TaskState>
  /** News of tasks whose call the history doesn't name, by the agent's id. */
  loose: Map<string, TaskState>
  /** Each subagent's entries, by its transcript's name. */
  sides: Map<string, HistoryEntry[]>
}

export const NO_TASKS: Tasks = { byCall: new Map(), loose: new Map(), sides: new Map() }

/** Folds a thread's task news, and keeps each subagent's entries apart from the thread's own. */
export function tasksOf(entries: HistoryEntry[]): Tasks {
  const tasks: Tasks = { byCall: new Map(), loose: new Map(), sides: new Map() }
  const callOfId = new Map<string, string>()
  const callOfSide = new Map<string, string>()
  const calls = new Map<string, HistoryEntry>()
  for (const entry of entries) {
    if (entry.kind === 'tool_call' && entry.tool && !entry.side) {
      if (!calls.has(entry.tool.id)) calls.set(entry.tool.id, entry)
      continue
    }
    if (entry.side) {
      const side = tasks.sides.get(entry.side) ?? []
      side.push(entry)
      tasks.sides.set(entry.side, side)
    }
    const news = entry.task
    if (!news) continue
    const call = news.call ?? callOfId.get(news.id) ?? (news.side ? callOfSide.get(news.side) : undefined) ?? null
    const known = call ? tasks.byCall.get(call) : tasks.loose.get(news.id)
    const state: TaskState = known ?? {
      call,
      ids: [],
      kind: null,
      status: 'running',
      side: null,
      // News is written where its call was made. A subagent's word of itself, in its own transcript, isn't that.
      inside: entry.side && entry.side !== news.side ? entry.side : null,
      summary: null,
      started_ms: (call ? calls.get(call)?.time_ms : undefined) ?? entry.time_ms,
      ended_ms: null,
      resumes: null,
    }
    if (!known && call) resumed(state, news, tasks.byCall.get(callOfId.get(news.id) ?? ''), calls)
    if (!state.ids.includes(news.id)) state.ids.push(news.id)
    state.kind ??= news.kind === 'subagent' || news.kind === 'background' ? news.kind : null
    state.side ??= news.side
    state.summary = news.summary ?? state.summary
    // News that it runs, such as the tie to its transcript, comes in any order and never undoes its end. Once ignored,
    // nothing the agent says of it counts.
    if (state.status !== 'ignored' && (news.status !== 'running' || state.ended_ms === null)) {
      state.status = news.status
      state.ended_ms = news.status === 'running' ? null : (state.ended_ms ?? entry.time_ms)
    }
    if (call) {
      tasks.byCall.set(call, state)
      callOfId.set(news.id, call)
      if (state.side) callOfSide.set(state.side, call)
      // News that came before its call was named moves to it.
      const early = tasks.loose.get(news.id)
      if (early && early !== state) {
        tasks.loose.delete(news.id)
        state.summary ??= early.summary
      }
    } else tasks.loose.set(news.id, state)
  }
  return tasks
}

/**
 * A run of a subagent its own call didn't start takes after the run that did: its kind and labels, and its transcript
 * unless the news names one of its own, as over ACP, where each call keeps its own.
 */
function resumed(state: TaskState, news: TaskView, earlier: TaskState | undefined, calls: Map<string, HistoryEntry>) {
  if (!earlier || earlier.call === state.call || earlier.kind !== 'subagent') return
  state.kind = earlier.kind
  state.side = news.side ?? earlier.side
  state.resumes = earlier.resumes ?? (earlier.call ? (calls.get(earlier.call) ?? null) : null)
}

/** The part of a subagent's transcript a run of it wrote: from its call until the next run's. */
export function runOf(tasks: Tasks, task: TaskState): { from_ms: number | null; until_ms: number | null } {
  let until_ms: number | null = null
  for (const other of tasks.byCall.values()) {
    if (other === task || other.side !== task.side || other.resumes === null || other.started_ms <= task.started_ms) continue
    until_ms = until_ms === null ? other.started_ms : Math.min(until_ms, other.started_ms)
  }
  return { from_ms: task.resumes ? task.started_ms : null, until_ms }
}

/**
 * The tasks the thread's own agent started that still run, oldest first. What a subagent started, its own subagents
 * and the commands it left in the background, shows in that subagent's card and not here.
 */
export function running(tasks: Tasks): TaskState[] {
  return [...tasks.byCall.values(), ...tasks.loose.values()]
    .filter((task) => task.status === 'running' && task.inside === null)
    .sort((a, b) => a.started_ms - b.started_ms)
}

/** How long before a task with no news reads as having gone quiet rather than running: its session has likely ended. */
export const QUIET_MS = 60 * 60 * 1000

/** Whether a thread whose last news came at `last_ms` may still be running what it started. */
export function mayRun(last_ms: number, agentRuns: boolean, now: number): boolean {
  return agentRuns || now - last_ms < QUIET_MS
}

/** The thread's subagents and background commands, folded from its whole history. */
export const TasksContext = createContext<Tasks>(NO_TASKS)

/** Whether the thread's session may still be running its tasks: it did something lately, or its agent runs here. */
export const SessionLive = createContext<boolean>(false)

/**
 * The background commands the thread's agent runs here, by their calls, and how to end one; and, where the daemon that
 * has the thread serves it, how to have Silt stop counting a task as running, which stops nothing.
 */
export interface Stoppable {
  calls: ReadonlySet<string>
  stop: (call: string) => void
  /** None where ignoring isn't offered, as in the hosted app. */
  ignore: ((call: string) => void) | null
  /** The calls whose ignoring was asked for and isn't in the history yet. */
  ignoring: ReadonlySet<string>
}

export const StoppableTasks = createContext<Stoppable>({
  calls: new Set(),
  stop: () => undefined,
  ignore: null,
  ignoring: new Set(),
})

/**
 * What a running task's menus offer: its card, from the strip; Stop, where it works; and Ignore, where the daemon that
 * has the thread serves it, unless it's being ignored already.
 */
export function taskItems(call: string, stoppable: Stoppable, show?: () => void): MenuItem[] {
  const items: MenuItem[] = []
  if (show) items.push({ label: 'Show its card', icon: 'list', onSelect: show })
  if (stoppable.calls.has(call)) items.push({ label: 'Stop', icon: 'stop', onSelect: () => stoppable.stop(call) })
  const ignore = stoppable.ignore
  if (ignore && !stoppable.ignoring.has(call))
    items.push({
      label: 'Ignore',
      icon: 'eyeOff',
      hint: 'stops nothing',
      title: 'Stop counting it as running, for when Silt has it wrong',
      divided: items.length > 0,
      onSelect: () => ignore(call),
    })
  return items
}

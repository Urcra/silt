import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { afterEach, expect, test, vi } from 'vitest'
import type { HistoryEntry, ToolView } from '../api'
import { SessionLive, type Stoppable, StoppableTasks, TasksContext, tasksOf } from '../tasks'
import { RunningStrip, TaskCard } from './Tasks'

afterEach(cleanup)

const agentCall = (id: string, tool: Partial<ToolView>): HistoryEntry =>
  ({
    index: 1,
    thread: 't',
    origin: 'own',
    kind: 'tool_call',
    text: 'Agent {}',
    time_ms: 1000,
    rewound: false,
    side: null,
    task: null,
    tool: { id, name: 'Agent', kind: 'subagent', subject: null, detail: null, subagent: null, questions: [], ...tool },
  }) as HistoryEntry

const news = (call: string, status = 'running', time_ms = 2000): HistoryEntry =>
  ({
    index: 2,
    thread: 't',
    origin: 'own',
    kind: 'task',
    text: '',
    time_ms,
    rewound: false,
    side: null,
    task: { id: `task-${call}`, call, kind: 'subagent', status, side: null, summary: null },
  }) as HistoryEntry

const offered = (more: Partial<Stoppable> = {}): Stoppable => ({
  calls: new Set(),
  stop: vi.fn(),
  ignore: vi.fn(),
  ignoring: new Set(),
  ...more,
})

function shown(entries: HistoryEntry[], children: ReactNode, stoppable = offered({ ignore: null })) {
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <StoppableTasks.Provider value={stoppable}>
        <SessionLive.Provider value>
          <TasksContext.Provider value={tasksOf(entries)}>{children}</TasksContext.Provider>
        </SessionLive.Provider>
      </StoppableTasks.Provider>
    </QueryClientProvider>,
  )
}

const items = () => screen.getAllByRole('menuitem').map((item) => item.textContent)

test("a named subagent's card shows its name beside its kind and what it was asked", () => {
  const call = agentCall('c1', { subject: 'Map the lexer', detail: 'Explore', subagent: 'lexer-scout' })
  shown([call, news('c1')], <TaskCard step={{ call, result: null, images: [] }} />)
  const card = screen.getByTestId('task')
  expect(within(card).getByTestId('task-name').textContent).toBe('lexer-scout')
  expect(within(card).getByText('Explore')).toBeTruthy()
  expect(within(card).getByText('Map the lexer')).toBeTruthy()
})

test('an unnamed subagent shows no name', () => {
  const call = agentCall('c1', { subject: 'Map the lexer', detail: 'Explore' })
  shown([call, news('c1')], <TaskCard step={{ call, result: null, images: [] }} />)
  expect(screen.queryByTestId('task-name')).toBeNull()
})

test('the running strip names a named subagent', () => {
  const entries = [agentCall('c1', { subject: 'Map the lexer', subagent: 'lexer-scout' }), news('c1')]
  shown(entries, <RunningStrip labels={() => ({ title: 'Map the lexer', name: 'lexer-scout' })} />)
  const strip = screen.getByTestId('running-tasks')
  expect(within(strip).getByText('lexer-scout')).toBeTruthy()
  expect(within(strip).getByText('Map the lexer')).toBeTruthy()
})

test('the running strip leaves out what a subagent started, which its card shows', () => {
  const nested = { ...agentCall('c2', { subject: 'Critique the screens' }), index: 3, side: 'c1' } as HistoryEntry
  const entries = [
    agentCall('c1', { subject: 'Map the lexer' }),
    news('c1'),
    nested,
    { ...news('c2'), index: 4, side: 'c1' } as HistoryEntry,
  ]
  shown(
    entries,
    <>
      <RunningStrip labels={(task) => ({ title: task.call ?? '', name: null })} />
      <TaskCard step={{ call: nested, result: null, images: [] }} />
    </>,
  )
  const strip = screen.getByTestId('running-tasks')
  expect(within(strip).getByText('c1')).toBeTruthy()
  expect(within(strip).queryByText('c2')).toBeNull()
  expect(within(screen.getByTestId('task')).getByText('running')).toBeTruthy()
})

test('a call that failed before starting a subagent says it failed', () => {
  const call = agentCall('f1', {})
  const result = {
    ...call,
    index: 2,
    kind: 'tool_result',
    tool: null,
    outcome: { call: 'f1', failed: true, exit_code: null, answers: [] },
  } as HistoryEntry
  shown([call, result], <TaskCard step={{ call, result, images: [] }} />)
  expect(within(screen.getByTestId('task')).getByText('failed')).toBeTruthy()
})

test("a resumed subagent's card names it as its first call did, and doesn't take the message's result for its report", () => {
  const first = agentCall('c1', { subject: 'Build the hearth', detail: 'general-purpose', subagent: 'hearth' })
  const message = {
    ...agentCall('s1', { name: 'SendMessage', kind: 'other', subject: 'Bigger fire' }),
    index: 3,
    time_ms: 3000,
  }
  const resumed = { ...news('s1'), index: 4, time_ms: 4000, task: { ...news('s1').task!, id: 'task-c1' } }
  const result = {
    ...news('s1'),
    index: 5,
    kind: 'tool_result',
    text: '{"success":true,"message":"Resuming agent"}',
    task: null,
    outcome: { call: 's1', failed: false, exit_code: null, answers: [] },
  }
  const done = { ...resumed, index: 6, task: { ...resumed.task!, status: 'completed', summary: 'Fire is bigger' } }
  shown([first, news('c1'), message, resumed, done], <TaskCard step={{ call: message, result, images: [] }} />)
  const card = screen.getByTestId('task')
  expect(within(card).getByTestId('task-name').textContent).toBe('hearth')
  expect(within(card).getByText('general-purpose, resumed')).toBeTruthy()
  within(card).getByRole('button', { expanded: false }).click()
  expect(screen.queryByText('Reported back')).toBeNull()
})

test("a running strip row's right-click offers Stop only where it works, and Ignore where it's offered", () => {
  const entries = [agentCall('c1', { subject: 'Map the lexer' }), news('c1'), agentCall('c2', {}), news('c2')]
  const stoppable = offered({ calls: new Set(['c2']) })
  shown(entries, <RunningStrip labels={(task) => ({ title: task.call ?? '', name: null })} />, stoppable)
  const [first, second] = screen.getAllByTestId('running-task')
  fireEvent.contextMenu(first)
  expect(items()).toEqual(['Show its card', 'Ignorestops nothing'])
  fireEvent.click(screen.getByRole('menuitem', { name: /Ignore/ }))
  expect(stoppable.ignore).toHaveBeenCalledWith('c1')
  fireEvent.contextMenu(second)
  expect(items()).toEqual(['Show its card', 'Stop', 'Ignorestops nothing'])
})

test('the hosted app offers no Ignore, and a row being ignored reads so', () => {
  const entries = [agentCall('c1', {}), news('c1')]
  shown(entries, <RunningStrip labels={() => ({ title: 'Map the lexer', name: null })} />, offered({ ignore: null }))
  fireEvent.contextMenu(screen.getByTestId('running-task'))
  expect(items()).toEqual(['Show its card'])
  cleanup()
  shown(entries, <RunningStrip labels={() => ({ title: 'Map the lexer', name: null })} />, offered({ ignoring: new Set(['c1']) }))
  expect(within(screen.getByTestId('running-task')).getByText('ignoring…')).toBeTruthy()
})

test("an ignored task's card says so, and when, and offers nothing more", () => {
  const call = agentCall('c1', { subject: 'Map the lexer' })
  const at = new Date(2026, 11, 22, 14, 5).getTime()
  shown([call, news('c1'), news('c1', 'ignored', at)], <TaskCard step={{ call, result: null, images: [] }} />, offered())
  const card = screen.getByTestId('task')
  expect(within(card).getByText('ignored')).toBeTruthy()
  expect(within(card).queryByRole('button', { name: /actions for/ })).toBeNull()
  fireEvent.click(within(card).getByRole('button', { expanded: false }))
  const time = new Date(at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  expect(
    within(card).getByText(`You ignored it at ${time}: Silt no longer counts it as running. Nothing was stopped.`),
  ).toBeTruthy()
})

test("a running task's card offers Ignore from its ⋯", () => {
  const call = agentCall('c1', { subject: 'Map the lexer' })
  shown([call, news('c1')], <TaskCard step={{ call, result: null, images: [] }} />, offered())
  fireEvent.click(screen.getByRole('button', { name: 'actions for Map the lexer' }))
  expect(items()).toEqual(['Ignorestops nothing'])
})

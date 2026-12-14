import { expect, test } from 'vitest'
import type { CloudCallView, HistoryEntry } from './api.generated'
import { cloudOfCall } from './askCall'
import { cloudCallFor, cloudState } from './cloudCalls'
import { tasked } from './transcript'
import { NO_TASKS } from './tasks'

const call = (name: string, input: object, time_ms = 10_000): HistoryEntry =>
  ({
    index: 3,
    thread: 'caller',
    origin: 'own',
    kind: 'tool_call',
    text: `${name} ${JSON.stringify(input)}`,
    time_ms,
    rewound: false,
    side: null,
    task: null,
    tool: { id: 'c1', name, kind: 'other', subject: null, detail: null, subagent: null, questions: [] },
  }) as unknown as HistoryEntry

const made = (more: Partial<CloudCallView>): CloudCallView => ({
  id: 'ab12cd34',
  kind: 'start',
  of: null,
  caller: 'caller',
  caller_agent: 'Claude Code',
  caller_agent_id: 'claude-code',
  cloud: 'claude',
  cloud_name: 'Claude Code on the web',
  vendor: 'anthropic',
  plan: 'your Claude plan',
  repo: 'github.com/acme/api',
  branch: 'main',
  workspace: 'default',
  title: 'Rewrite the backoff',
  text: 'Rewrite the backoff',
  state: 'asking',
  approval: null,
  words: null,
  why: null,
  usage_limit: false,
  session: null,
  url: null,
  thread: null,
  report: null,
  warnings: [],
  asked_ms: 10_200,
  answered_ms: null,
  ended_ms: null,
  ...more,
})

test('a call that starts or follows up a cloud session is read from its input, whatever the tool is called', () => {
  expect(cloudOfCall(call('mcp__silt__silt_cloud', { task: 'Rewrite the backoff', title: 'Backoff' }))).toEqual({
    tool: 'silt_cloud',
    text: 'Rewrite the backoff',
    agent: undefined,
    title: 'Backoff',
    to: undefined,
  })
  expect(cloudOfCall(call('silt_cloud_send (silt MCP Server)', { to: 'ab12cd34', text: 'Cap the wait' }))?.to).toBe('ab12cd34')
  expect(cloudOfCall(call('mcp__silt__silt_cloud_wait', { to: 'ab12cd34' }))).toBeNull()
  expect(cloudOfCall(call('mcp__silt__silt_ask', { prompt: 'Review it' }))).toBeNull()
})

test('a cloud call stands on its own in its turn', () => {
  const step = { call: call('mcp__silt__silt_cloud', { task: 'Rewrite the backoff' }), result: null, images: [] }
  expect(tasked(step, NO_TASKS)).toBe(true)
})

test('a call is matched to the cloud call it made, by thread, kind and text', () => {
  const calls = [
    made({ id: 'other thread', caller: 'someone' }),
    made({ id: 'earlier', asked_ms: 1_000 }),
    made({ id: 'this one' }),
    made({ id: 'a follow-up', kind: 'send' }),
  ]
  expect(cloudCallFor(calls, 'caller', call('mcp__silt__silt_cloud', { task: ' Rewrite the backoff ' }))?.id).toBe('this one')
  expect(
    cloudCallFor(calls, 'caller', call('mcp__silt__silt_cloud_send', { to: 'ab12cd34', text: 'Rewrite the backoff' }))?.id,
  ).toBe('a follow-up')
})

test('its tag says who stopped it', () => {
  expect(cloudState(made({}))).toEqual({ label: 'asks you', tone: 'warn' })
  expect(cloudState(made({ state: 'refused', answered_ms: 11_000 })).label).toBe('refused')
  expect(cloudState(made({ state: 'refused' })).label).toBe('not allowed')
  expect(cloudState(made({ state: 'failed', usage_limit: true })).label).toBe('usage limit')
  expect(cloudState(made({ state: 'running', kind: 'send' })).label).toBe('sent')
})

import { expect, test } from 'vitest'
import type { ThreadSummary } from './api'
import { inWorkspace, workspaceOf, workspaceValue } from './workspace'

const WORK = 'https://work.example'
const OSS = 'https://oss.example'

function thread(
  id: string,
  server: string | null,
  repo: string,
  local_only = false,
  workspace: string | null = null,
): ThreadSummary {
  return {
    id,
    repo,
    title: id,
    agent: null,
    created_ms: 0,
    messages: 0,
    edits: 0,
    shared: false,
    location: 'here',
    forked_from: null,
    owner: '',
    collaborators: [],
    writable: true,
    agent_state: null,
    background: 0,
    last_ms: 0,
    merged: false,
    review: false,
    mine: {
      pinned: false,
      snoozed_until: null,
      snoozed_at: null,
      wake_on_activity: false,
      settled: false,
      seen_ms: null,
      reviewed_turn: null,
    },
    visibility: null,
    server,
    local_only,
    workspace,
    cloud: null,
    cloud_agent: null,
    machine: null,
    agent_settings: null,
    computer: false,
    terminal: false,
  }
}

test('a workspace holds the threads of its server, which is one org, or of this machine', () => {
  const app = thread('a', WORK, 'acme/app')
  const tools = thread('b', WORK, 'acme/tools')
  const open = thread('c', OSS, 'acme/app')
  const kept = thread('d', null, 'acme/app', true)
  const shown = (workspace: Parameters<typeof inWorkspace>[1]) =>
    [app, tools, open, kept].filter((each) => inWorkspace(each, workspace)).map((each) => each.id)
  expect(shown({ kind: 'all' })).toEqual(['a', 'b', 'c', 'd'])
  expect(shown({ kind: 'server', server: WORK })).toEqual(['a', 'b'])
  expect(shown({ kind: 'server', server: OSS })).toEqual(['c'])
  expect(shown({ kind: 'local' })).toEqual(['d'])
})

test('a workspace reads back from its select value', () => {
  for (const workspace of [
    { kind: 'all' } as const,
    { kind: 'local' } as const,
    { kind: 'server', server: WORK } as const,
    { kind: 'workspace', id: 'work', server: WORK } as const,
    { kind: 'workspace', id: 'experiments', server: null } as const,
  ]) {
    expect(workspaceOf(workspaceValue(workspace))).toEqual(workspace)
  }
})

test("one of this machine's workspaces holds the threads made in it (ADR 0065)", () => {
  const work = thread('w', WORK, 'acme/app', false, 'work')
  const mine = thread('p', OSS, 'me/silt', false, 'personal')
  const shown = [work, mine]
    .filter((each) => inWorkspace(each, { kind: 'workspace', id: 'work', server: WORK }))
    .map((each) => each.id)
  expect(shown).toEqual(['w'])
})

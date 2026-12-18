import { expect, test } from 'vitest'
import { continueOn, missingAccount, nameProblem, offeredOn, pickAccount, savedAccounts } from './accounts'
import type { AccountView, AccountsView, AgentChoice, WorkspaceView } from './api'

function account(agent: string, name: string, more: Partial<AccountView> = {}): AccountView {
  return {
    agent,
    agent_name: agent === 'agy' ? 'Antigravity' : 'Claude Code',
    name,
    label: name === 'default' ? 'Your own' : 'Acme',
    colour: name === 'default' ? null : 'slate',
    home: `/home/me/.local/share/silt/accounts/${agent}/${name}`,
    managed: name !== 'default',
    signed_in: true,
    apart: 'yes',
    default_in: [],
    refused_in: [],
    sign_in: null,
    api_key: null,
    stored: name === 'default' ? null : { agent, name, label: 'Acme' },
    ...more,
  }
}

const view: AccountsView = {
  accounts: [account('agy', 'default'), account('agy', 'acme'), account('claude', 'default'), account('claude', 'acme')],
  only_default: [account('codex', 'default')],
  agents: [
    ['agy', 'Antigravity'],
    ['claude', 'Claude Code'],
    ['codex', 'Codex'],
  ],
  key_only: ['opencode'],
  error: null,
}

function workspace(agents: string[] | null, accounts: Record<string, string> = {}): WorkspaceView {
  const policy = agents ? { agents } : {}
  return {
    workspace: { id: 'acme', name: 'Acme', server: null, rules: [], defaults: { accounts }, env: {}, policy },
    org_policy: null,
    waiting_for_policy: false,
    leave_pending: false,
    effective: policy,
    projects: [],
  }
}

test("a start picks the account chosen, else the workspace's, else the only one allowed, else the default", () => {
  expect(pickAccount(view, 'codex', workspace(null))).toBeUndefined()
  expect(pickAccount(view, 'agy', workspace(null), 'acme')).toBe('acme')
  expect(pickAccount(view, 'agy', workspace(null, { agy: 'acme' }))).toBe('acme')
  expect(pickAccount(view, 'agy', workspace(['agy:acme']))).toBe('acme')
  expect(pickAccount(view, 'agy', workspace(['agy:acme']), 'default')).toBe('acme')
  expect(pickAccount(view, 'antigravity-acp', workspace(null))).toBe('default')
  expect(pickAccount(view, 'agy', workspace(['claude']))).toBeUndefined()
})

test('a thread on an account this machine lacks goes on on another the workspace allows', () => {
  const agents = [
    { id: 'antigravity-acp', name: 'Google Antigravity' },
    { id: 'claude-acp', name: 'Claude Agent' },
  ]
  expect(missingAccount(view, 'agy', 'acme')).toBeUndefined()
  expect(missingAccount(view, 'agy', null)).toBeUndefined()
  expect(missingAccount({ ...view, error: 'broken' }, 'agy', 'work')).toBeUndefined()
  const missing = missingAccount(view, 'agy', 'work')!
  expect(missing).toEqual({ agent: 'agy', name: 'work', title: 'Antigravity · Work' })
  expect(continueOn(view, agents, workspace(null), missing)).toEqual({
    agent: 'antigravity-acp',
    account: 'default',
    title: 'Google Antigravity · Your own',
  })
  const acme = missingAccount({ ...view, accounts: view.accounts.filter((each) => each.agent !== 'agy') }, 'agy', 'acme')!
  expect(continueOn(view, agents, workspace(['agy:acme', 'claude:acme']), acme)).toEqual({
    agent: 'claude-acp',
    account: 'acme',
    title: 'Claude Agent · Acme',
  })
  expect(continueOn(view, agents, workspace(['codex']), acme)).toBeUndefined()
})

test('names are checked as the daemon checks them', () => {
  expect(nameProblem('acme')).toBeUndefined()
  expect(nameProblem('acme-2')).toBeUndefined()
  expect(nameProblem('default')).toBeDefined()
  expect(nameProblem('Acme')).toBeDefined()
  expect(nameProblem('-acme')).toBeDefined()
  expect(nameProblem('a'.repeat(33))).toBeDefined()
})

test("the file sent back is each account as the daemon keeps it, without each agent's default", () => {
  const work = { agent: 'codex', name: 'work', label: 'Work', api_key: { kind: 'command' as const, command: 'op read x' } }
  const named = { ...view, accounts: [...view.accounts, account('codex', 'work', { stored: work })] }
  expect(savedAccounts(named)).toEqual([
    { agent: 'agy', name: 'acme', label: 'Acme' },
    { agent: 'claude', name: 'acme', label: 'Acme' },
    work,
  ])
})

test("an account's own models are offered where it has run", () => {
  const choice = { id: 'claude-acp', name: 'Claude', settings: [], modes: null, accounts: {} } as unknown as AgentChoice
  const model = { id: 'model' } as AgentChoice['settings'][number]
  const ran = { ...choice, accounts: { acme: { settings: [model], modes: null } } } as AgentChoice
  expect(offeredOn(ran, 'acme')?.settings).toEqual([model])
  expect(offeredOn(ran, 'default')?.settings).toEqual([])
  expect(offeredOn(choice, undefined)).toBe(choice)
})

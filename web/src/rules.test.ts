import { expect, test } from 'vitest'
import type { WorkspaceView } from './api'
import {
  agentKey,
  agentName,
  agentRefused,
  capOf,
  chipTicked,
  entryName,
  listAllows,
  presetRefused,
  ruleChips,
  rulesLine,
  splitEntry,
  toggleChip,
  within,
} from './rules'

function work(org: boolean): WorkspaceView {
  const policy = { agents: ['copilot'], max_preset: 'ask_before_commands' as const }
  return {
    workspace: {
      id: 'work',
      name: 'Work',
      server: { url: 'https://silt.acme.dev' },
      rules: [],
      defaults: {},
      env: {},
      policy: org ? {} : policy,
    },
    org_policy: org ? { org: 'acme', server: 'https://silt.acme.dev', policy } : null,
    waiting_for_policy: false,
    leave_pending: false,
    effective: policy,
    projects: [],
  }
}

test('presets are capped by what goes through without asking', () => {
  expect(within('plan', 'ask_before_commands')).toBe(true)
  expect(within('full_access', 'ask_before_commands')).toBe(false)
  expect(within('full_access', null)).toBe(true)
})

test('an agent the rules refuse says whose rule it is', () => {
  expect(agentKey('claude-acp')).toBe('claude')
  expect(agentRefused(work(true), 'github-copilot-cli')).toBeUndefined()
  expect(agentRefused(work(true), 'claude-acp')).toBe("Not allowed in Work · acme's policy")
  expect(agentRefused(work(false), 'codex-acp')).toBe('Not allowed in Work · your rules')
  expect(presetRefused(work(true), 'full_access')).toBe('acme allows at most Ask before commands')
  expect(presetRefused(work(false), 'full_access')).toBe('Your rules allow at most Ask before commands')
  expect(presetRefused(work(true), 'plan')).toBeUndefined()
  expect(rulesLine(work(true).effective)).toBe('GitHub Copilot only · at most Ask before commands')
})

test('agents are known by their ids, keys and commands', () => {
  expect(agentKey('claude-acp')).toBe('claude')
  expect(agentKey('claude')).toBe('claude')
  expect(agentKey('github-copilot-cli')).toBe('copilot')
  expect(agentName('codex-acp')).toBe('Codex')
  expect(agentName('junie')).toBe('junie')
})

test('Auto sits between Ask before commands and Full access', () => {
  expect(within('auto', 'ask_before_commands')).toBe(false)
  expect(within('ask_before_commands', 'auto')).toBe(true)
  expect(within('auto', 'auto')).toBe(true)
  expect(within('full_access', 'auto')).toBe(false)
})

test("an agent in Silt's sandbox is held to the cap for it, else the one outside (ADR 0172)", () => {
  const policy = {
    max_preset: 'ask_before_commands' as const,
    max_preset_sandboxed: 'full_access' as const,
    silt_sandbox: true,
  }
  const view: WorkspaceView = {
    ...work(true),
    org_policy: { org: 'acme', server: 'https://silt.acme.dev', policy },
    effective: policy,
  }
  expect(capOf(policy)).toBe('full_access')
  expect(capOf(policy, false)).toBe('ask_before_commands')
  expect(capOf({ max_preset: 'plan' }, true)).toBe('plan')
  expect(presetRefused(view, 'full_access')).toBeUndefined()
  expect(presetRefused(view, 'full_access', false)).toBe('acme allows at most Ask before commands')
  expect(rulesLine(policy)).toBe("at most Ask before commands · in Silt's sandbox, up to Full access")
})

test('rules name an agent for every account, or one account of it (ADR 0230)', () => {
  expect(splitEntry('agy:acme')).toEqual({ agent: 'agy', account: 'acme' })
  expect(splitEntry('agy')).toEqual({ agent: 'agy' })
  expect(listAllows(['agy'], 'antigravity-acp', 'acme')).toBe(true)
  expect(listAllows(['agy:acme'], 'agy', 'acme')).toBe(true)
  expect(listAllows(['agy:acme'], 'agy', 'default')).toBe(false)
  expect(listAllows(['agy:acme'], 'agy')).toBe(true)
  expect(listAllows(['claude'], 'agy')).toBe(false)
  const view = { ...work(false), effective: { agents: ['agy:acme', 'claude'] } }
  expect(agentRefused(view, 'agy', 'acme')).toBeUndefined()
  expect(agentRefused(view, 'agy', 'default')).toBe('Not allowed in Work · your rules')
  expect(agentRefused(view, 'antigravity-acp')).toBeUndefined()
  expect(entryName('agy:acme', () => 'Acme')).toBe('Antigravity · Acme')
  expect(rulesLine({ agents: ['agy:acme', 'claude'] })).toBe('Antigravity · acme, Claude Code only')
})

test('an agent with several accounts here gets a chip for each, and all of them ticked saves the agent (ADR 0230)', () => {
  expect(ruleChips('agy', ['default', 'acme'])).toEqual(['agy:default', 'agy:acme'])
  expect(ruleChips('codex', ['default'])).toEqual(['codex'])
  expect(ruleChips('codex', [])).toEqual(['codex'])
  const accounts = ['default', 'acme']
  expect(chipTicked(['agy'], 'agy:acme')).toBe(true)
  expect(chipTicked(['agy:acme'], 'agy:default')).toBe(false)
  expect(toggleChip([], 'agy:acme', accounts)).toEqual(['agy:acme'])
  expect(toggleChip(['agy:acme'], 'agy:default', accounts)).toEqual(['agy'])
  expect(toggleChip(['agy', 'claude'], 'agy:default', accounts)).toEqual(['claude', 'agy:acme'])
  expect(toggleChip(['agy:acme'], 'agy:acme', accounts)).toEqual([])
  expect(toggleChip(['agy:work', 'agy:acme'], 'agy:acme', accounts)).toEqual(['agy:work'])
  expect(toggleChip(['codex'], 'codex', ['default'])).toEqual([])
  expect(toggleChip(['codex:default'], 'codex', ['default'])).toEqual([])
  expect(toggleChip([], 'codex', [])).toEqual(['codex'])
})

import { expect, test } from 'vitest'
import { agentColor, agentLabel, cacheHitRatio, fmtPct, fmtTok, fmtUsd, workspaceParam } from './usageFormat'

test('formats USD, token counts, percentages, and cache hit ratios cleanly', () => {
  expect(fmtUsd(0)).toBe('$0.00')
  expect(fmtUsd(0.002)).toBe('<$0.01')
  expect(fmtUsd(12.345)).toBe('$12.35')
  expect(fmtUsd(1234.5)).toBe('$1,234.50')

  expect(fmtTok(0)).toBe('0')
  expect(fmtTok(842)).toBe('842')
  expect(fmtTok(14_200)).toBe('14.2k')
  expect(fmtTok(2_450_000)).toBe('2.5M')
  expect(fmtTok(1_250_000_000)).toBe('1.25B')

  expect(fmtPct(0)).toBe('0.0%')
  expect(fmtPct(0.8421)).toBe('84.2%')

  expect(cacheHitRatio({ input: 100, cache_read: 900, cache_write: 0 })).toBeCloseTo(0.9)
  expect(cacheHitRatio({ input: 0, cache_read: 0, cache_write: 0 })).toBe(0)
})

test('maps canonical agents and workspace filters consistently', () => {
  expect(agentLabel('claude-code')).toBe('Claude Code')
  expect(agentLabel('local')).toBe('Local')
  expect(agentColor('claude-code')).toBe('var(--accent)')
  expect(agentColor('codex')).toBe('var(--machine-blue)')

  expect(workspaceParam({ kind: 'all' })).toBeUndefined()
  expect(workspaceParam({ kind: 'local' })).toBe('local')
  expect(workspaceParam({ kind: 'server', server: 'https://silt.example' })).toBe('server:https://silt.example')
  expect(workspaceParam({ kind: 'workspace', id: 'ws-1', server: null })).toBe('ws-1')
})

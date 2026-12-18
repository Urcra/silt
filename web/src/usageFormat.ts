// Shared token/cost formatting and color tokens for Usage analytics surfaces
// (Settings › Usage, Thread Details, Turn footer, and Merge Request review).

import { agentKey, agentName } from './rules'
import type { Workspace } from './workspace'

/** Agents whose plan usage Silt reads, by `agentKey`; others aren't asked (ADR 0095). */
export const READS_PLAN_USAGE = ['claude', 'codex', 'qudiks', 'copilot', 'agy']

export const TOKEN_COLORS = {
  input: 'var(--fg-2)',
  cacheRead: 'var(--ok)',
  cacheWrite: 'var(--warn)',
  thinking: 'var(--info)',
  output: 'var(--accent)',
} as const

const AGENT_COLORS: Record<string, string> = {
  claude: 'var(--accent)',
  codex: 'var(--machine-blue)',
  agy: 'var(--ok)',
  gemini: 'var(--info)',
  opencode: 'var(--machine-plum)',
  copilot: 'var(--warn)',
  local: 'var(--machine-sand)',
}

const PROJECT_PALETTE = [
  'var(--accent)',
  'var(--machine-blue)',
  'var(--ok)',
  'var(--machine-plum)',
  'var(--warn)',
  'var(--info)',
  'var(--machine-sand)',
]

export function agentColor(agent: string): string {
  return AGENT_COLORS[agentKey(agent)] ?? 'var(--fg-2)'
}

export function agentLabel(agent: string): string {
  const key = agentKey(agent)
  if (key === 'local') return 'Local'
  return agentName(agent)
}

export function projectColor(index: number): string {
  return PROJECT_PALETTE[index % PROJECT_PALETTE.length]!
}

export function fmtUsd(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '$0.00'
  if (value < 0.01) return '<$0.01'
  return `$${value.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`
}

export function fmtTok(value: number): string {
  if (!Number.isFinite(value) || value <= 0) return '0'
  if (value >= 1e9) return `${(value / 1e9).toFixed(2)}B`
  if (value >= 1e6) return `${(value / 1e6).toFixed(1)}M`
  if (value >= 1e3) return `${(value / 1e3).toFixed(1)}k`
  return String(Math.round(value))
}

export function fmtPct(ratio: number): string {
  if (!Number.isFinite(ratio) || ratio <= 0) return '0.0%'
  return `${(ratio * 100).toFixed(1)}%`
}

export function cacheHitRatio(counts: {
  input: number
  cache_read: number
  cache_write: number
  cache_write_1h?: number
}): number {
  const prompt = counts.input + counts.cache_read + counts.cache_write + (counts.cache_write_1h ?? 0)
  return prompt > 0 ? counts.cache_read / prompt : 0
}

export function workspaceParam(workspace: Workspace): string | undefined {
  switch (workspace.kind) {
    case 'all':
      return undefined
    case 'local':
      return 'local'
    case 'server':
      return `server:${workspace.server}`
    case 'workspace':
      return workspace.id
  }
}

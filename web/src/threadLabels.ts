import type { ThreadSummary } from './api'

export interface LabelOption {
  spec: string
  key: string
  value: string
  count: number
}

/** Sorted `[key, value]` entries from a thread's label map (ADR 0221). */
export function labelEntries(labels: Record<string, string> | undefined): [string, string][] {
  if (!labels) return []
  return Object.entries(labels).sort(([a], [b]) => a.localeCompare(b))
}

/** Whether `labels` satisfies every `key=value` or `key` filter (AND semantics). */
export function matchesLabelFilters(labels: Record<string, string> | undefined, filters: string[]): boolean {
  if (filters.length === 0) return true
  if (!labels) return false
  return filters.every((spec) => {
    const eq = spec.indexOf('=')
    if (eq === -1) return Object.hasOwn(labels, spec)
    const key = spec.slice(0, eq)
    const value = spec.slice(eq + 1)
    return labels[key] === value
  })
}

/** Distinct `key=value` labels present across `threads`, with thread counts. */
export function allLabelOptions(threads: ThreadSummary[]): LabelOption[] {
  const counts = new Map<string, LabelOption>()
  for (const thread of threads) {
    for (const [key, value] of labelEntries(thread.labels)) {
      const spec = `${key}=${value}`
      const existing = counts.get(spec)
      if (existing) existing.count += 1
      else counts.set(spec, { spec, key, value, count: 1 })
    }
  }
  return [...counts.values()].sort((a, b) => a.key.localeCompare(b.key) || a.value.localeCompare(b.value))
}

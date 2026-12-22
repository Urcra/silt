// Usage and cost as the daemon adds them up (ADR 0223), over the demo's threads and a made-up week before them.

import type {
  AgentUsageRow,
  CostBreakdown,
  HistoryEntry,
  ModelUsageRow,
  ProjectUsageRow,
  ThreadSummary,
  ThreadUsageRow,
  ThreadUsageView,
  TokenCounts,
  UsageBucket,
  UsageOverview,
} from '../src/api.generated'

/** API rates per million tokens, from `crates/silt-usage/src/prices.json`; a local model costs nothing. */
const RATES: Record<string, { input: number; cache_read: number; cache_write: number; output: number }> = {
  'claude-opus-5-5': { input: 4, cache_read: 0.2, cache_write: 5, output: 20 },
  'gpt-6.2-sol': { input: 2, cache_read: 0.1, cache_write: 2.5, output: 10 },
}
const FREE = { input: 0, cache_read: 0, cache_write: 0, output: 0 }

interface Use {
  model: string
  agent: string
  day: number
  thread: ThreadSummary
  tokens: TokenCounts
}

const DAY = 24 * 60 * 60_000
const NO_TOKENS: TokenCounts = { input: 0, cache_read: 0, cache_write: 0, cache_write_1h: 0, output: 0, reasoning: 0 }

const add = (a: TokenCounts, b: TokenCounts): TokenCounts => ({
  input: a.input + b.input,
  cache_read: a.cache_read + b.cache_read,
  cache_write: a.cache_write + b.cache_write,
  cache_write_1h: a.cache_write_1h + b.cache_write_1h,
  output: a.output + b.output,
  reasoning: a.reasoning + b.reasoning,
})
const total = (tokens: TokenCounts) => tokens.input + tokens.cache_read + tokens.cache_write + tokens.output

function costOf(uses: Use[]): CostBreakdown {
  const cost = { input: 0, cache_read: 0, cache_write: 0, output: 0, total: 0 }
  for (const { model, tokens } of uses) {
    const rate = RATES[model] ?? FREE
    for (const kind of ['input', 'cache_read', 'cache_write', 'output'] as const) cost[kind] += (tokens[kind] * rate[kind]) / 1e6
  }
  cost.total = cost.input + cost.cache_read + cost.cache_write + cost.output
  return cost
}

const saved = (uses: Use[]) =>
  uses.reduce((sum, { model, tokens }) => {
    const rate = RATES[model] ?? FREE
    return sum + (tokens.cache_read * (rate.input - rate.cache_read)) / 1e6
  }, 0)

const summed = (uses: Use[]) => {
  const tokens = uses.map((use) => use.tokens).reduce(add, NO_TOKENS)
  return { tokens, total_tokens: total(tokens), cost_usd: costOf(uses).total }
}

function by<K extends string>(uses: Use[], of: (use: Use) => K): [K, Use[]][] {
  const groups = new Map<K, Use[]>()
  for (const use of uses) groups.set(of(use), [...(groups.get(of(use)) ?? []), use])
  return [...groups].sort(([, a], [, b]) => costOf(b).total - costOf(a).total)
}

const threadsIn = (uses: Use[]) => new Set(uses.map((use) => use.thread.id)).size

type Recorded = { summary: ThreadSummary; history: HistoryEntry[] }

const AGENT: Record<string, string> = { claude: 'claude-code', codex: 'codex', local: 'local' }

function recorded({ summary, history }: Recorded): Use[] {
  return history.flatMap(({ usage, time_ms }) =>
    usage
      ? [
          {
            model: usage.model ?? '',
            agent: AGENT[summary.agent ?? ''] ?? 'codex',
            day: Math.floor(time_ms / DAY),
            thread: summary,
            tokens: {
              ...NO_TOKENS,
              input: usage.input,
              cache_read: usage.cache_read ?? 0,
              cache_write: usage.cache_write ?? 0,
              output: usage.output,
            },
          },
        ]
      : [],
  )
}

/** The week's earlier work, in thousands of output tokens a day for each model. */
const WEEK: [string, number[]][] = [
  ['claude-opus-5-5', [62, 48, 91, 35, 8, 74, 55]],
  ['gpt-6.2-sol', [40, 66, 38, 71, 12, 29, 58]],
  ['qwen3.6-27b', [0, 14, 22, 9, 31, 18, 11]],
]

function week(threads: Recorded[]): Use[] {
  const today = Math.floor(Date.now() / DAY)
  return WEEK.flatMap(([model, days]) => {
    const thread = threads.find(({ history }) => history.some((entry) => entry.usage?.model === model))
    return thread
      ? days.flatMap((thousands, at) => {
          const output = thousands * 1000
          const tokens = { ...NO_TOKENS, input: output * 2, cache_read: output * 38, cache_write: output * 3, output }
          const agent = AGENT[thread.summary.agent ?? ''] ?? 'codex'
          return output > 0 ? [{ model, agent, day: today - days.length + at, thread: thread.summary, tokens }] : []
        })
      : []
  })
}

const isLocal = (uses: Use[]) => uses.every((use) => !(use.model in RATES))
const nameOf = (repo: string) => repo.split('/').at(-1) ?? repo

export function overview(threads: Recorded[], query: URLSearchParams): UsageOverview {
  const wanted = (use: Use) =>
    (!query.get('agent') || query.get('agent') === use.agent) &&
    (!query.get('project') || query.get('project') === use.thread.repo)
  const everything = [...week(threads), ...threads.flatMap(recorded)]
  const uses = everything.filter(wanted)
  const costs = (group: Use[], of: (use: Use) => string) =>
    Object.fromEntries(by(group, of).map(([key, some]) => [key, costOf(some).total]))
  const counts = (group: Use[], of: (use: Use) => string) =>
    Object.fromEntries(by(group, of).map(([key, some]) => [key, summed(some).total_tokens]))
  const date = new Intl.DateTimeFormat('en-US', { month: 'short', day: 'numeric', timeZone: 'UTC' })
  const series = [...new Set(uses.map((use) => use.day))]
    .sort((a, b) => a - b)
    .map((day): UsageBucket => {
      const some = uses.filter((use) => use.day === day)
      return {
        key: new Date(day * DAY).toISOString().slice(0, 10),
        label: date.format(day * DAY),
        total_cost_usd: costOf(some).total,
        total_tokens: summed(some).total_tokens,
        cost_by_agent: costs(some, (use) => use.agent),
        tokens_by_agent: counts(some, (use) => use.agent),
        cost_by_project: costs(some, (use) => use.thread.repo),
        tokens_by_project: counts(some, (use) => use.thread.repo),
      }
    })
  const agents = by(uses, (use) => use.agent).map(([agent, some]): AgentUsageRow => ({
    agent,
    ...summed(some),
    threads: threadsIn(some),
    turns: some.length,
    local: isLocal(some),
  }))
  const projects = by(uses, (use) => use.thread.repo).map(([id, some]): ProjectUsageRow => ({
    id,
    name: nameOf(id),
    is_chat: false,
    agents: [...new Set(some.map((use) => use.agent))],
    ...summed(some),
    threads: threadsIn(some),
  }))
  const models = by(uses, (use) => use.model).map(([model, some]): ModelUsageRow => ({
    model,
    agent: some[0].agent,
    ...summed(some),
    cost_by_type: costOf(some),
    cache_savings_usd: saved(some),
    threads: threadsIn(some),
    turns: some.length,
    cost_source: isLocal(some) ? 'local' : 'bundled',
    local: isLocal(some),
    projects: [],
  }))
  const top = by(uses, (use) => use.thread.id).map(([id, some]): ThreadUsageRow => ({
    id,
    title: some[0].thread.title,
    project: nameOf(some[0].thread.repo),
    agent: some[0].agent,
    models: [...new Set(some.map((use) => use.model))],
    ...summed(some),
    turns: some.length,
    subagent_runs: 0,
    local: isLocal(some),
  }))
  const cost = costOf(uses)
  const { tokens, total_tokens } = summed(uses)
  return {
    total_cost_usd: cost.total,
    cost_by_type: cost,
    cache_savings_usd: saved(uses),
    tokens,
    total_tokens,
    unpriced_tokens: 0,
    unpriced_models: [],
    threads: threadsIn(uses),
    turns: uses.length,
    resolution: 'day',
    series,
    agents,
    projects,
    models,
    top_threads: top,
    available_projects: by(everything, (use) => use.thread.repo).map(([id]) => ({ id, name: nameOf(id) })),
    available_agents: by(everything, (use) => use.agent).map(([agent]) => agent),
    price_snapshot: 'Dec 2026',
    bundled_model_count: 60,
    indexing: false,
    indexing_behind: 0,
  }
}

export function ofOneThread(thread: Recorded): ThreadUsageView {
  const uses = recorded(thread)
  const all = summed(uses)
  return {
    thread_id: thread.summary.id,
    family_id: thread.summary.id,
    ...all,
    cost_by_type: costOf(uses),
    cache_savings_usd: saved(uses),
    unpriced_tokens: 0,
    local: isLocal(uses),
    models: by(uses, (use) => use.model).map(([model, some]) => ({
      model,
      ...summed(some),
      cost_source: isLocal(some) ? 'local' : 'bundled',
      local: isLocal(some),
    })),
    subagent_runs: 0,
    subagent_cost_usd: 0,
    subagent_tokens: 0,
    family_threads: 1,
    family_cost_usd: all.cost_usd,
    family_tokens: all.total_tokens,
  }
}

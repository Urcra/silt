// Settings › Usage (ADR 0223): token usage, cache hit/savings, and API-equivalent
// cost analytics across models, projects, agents, threads, and time — plus live
// plan limits (ADR 0095) and offline-first custom model pricing overrides/aliases.

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { useMemo, useState } from 'react'
import {
  api,
  type CostSource,
  type ModelPrice,
  type ModelUsageRow,
  type PriceOverride,
  type PriceOverrides,
  type Resolution,
  type UsageBucket,
  type UsagePricesView,
} from '../api'
import { useNow } from '../now'
import { keys, message } from '../query'
import { hosted } from '../served'
import { SETTINGS_HEADING } from '../settingsContext'
import {
  Button,
  Card,
  Chip,
  Dialog,
  EmptyState,
  Icon,
  IconButton,
  Input,
  KeyValue,
  Select,
  Skeleton,
  Tabs,
  Tag,
  cx,
  toast,
} from '../ui'
import {
  TOKEN_COLORS,
  agentColor,
  agentLabel,
  cacheHitRatio,
  fmtPct,
  fmtTok,
  fmtUsd,
  projectColor,
  workspaceParam,
} from '../usageFormat'
import { useWorkspace } from '../workspace'
import { AgentMark } from './AgentMark'
import { UsagePanel } from './UsageRing'

const HEADING = 'px-3 pb-2 text-left font-mono text-2xs font-normal tracking-[0.06em] text-fg-2 uppercase'
const PLAN_LIMIT_AGENTS = [
  { id: 'claude', label: 'Claude Code' },
  { id: 'codex', label: 'Codex' },
  { id: 'agy', label: 'Antigravity' },
  { id: 'copilot', label: 'Copilot' },
] as const

type Metric = 'cost' | 'tokens' | 'limits'
type Period = '1' | '7' | '30' | '90' | 'all'
type Breakdown = 'models' | 'projects' | 'agents' | 'threads' | 'time'

function shortId(id: string): string {
  return id.length > 8 ? id.slice(0, 8) : id
}

function sourceLabel(source: CostSource): string {
  switch (source) {
    case 'bundled':
      return 'Bundled price table'
    case 'fetched':
      return 'Fetched price list'
    case 'override':
      return 'Custom price override'
    case 'reported':
      return 'Agent-reported cost'
    case 'local':
      return 'Local model ($0.00)'
    case 'unpriced':
      return 'No price configured'
  }
}

export function ShareBar({
  label,
  segments,
  format,
}: {
  label?: string
  segments: { label: string; value: number; color: string }[]
  format: (value: number) => string
}) {
  const visible = segments.filter((segment) => segment.value > 0)
  const total = visible.reduce((sum, segment) => sum + segment.value, 0)
  if (total <= 0) return null
  return (
    <div className="flex min-w-0 flex-col gap-2">
      {label && (
        <div className="flex items-baseline justify-between gap-2">
          <span className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">{label}</span>
          <span className="font-mono text-2xs text-fg-3 tabular-nums">{format(total)}</span>
        </div>
      )}
      <div className="flex h-2 gap-0.5 overflow-hidden rounded-full bg-surface-2">
        {visible.map((segment) => (
          <div
            key={segment.label}
            title={`${segment.label}: ${format(segment.value)} (${fmtPct(segment.value / total)})`}
            className="h-full min-w-[3px] first:rounded-l-full last:rounded-r-full"
            style={{ flex: `${(segment.value / total) * 100} 1 0`, background: segment.color }}
          />
        ))}
      </div>
      <ul className="flex flex-wrap gap-x-4 gap-y-1 text-xs">
        {visible.map((segment) => (
          <li key={segment.label} className="flex items-center gap-1.5">
            <span aria-hidden="true" className="h-2 w-2 shrink-0 rounded-[2px]" style={{ background: segment.color }} />
            <span className="text-fg-2">{segment.label}</span>
            <span className="font-mono text-fg-1 tabular-nums">{format(segment.value)}</span>
            <span className="font-mono text-2xs text-fg-3 tabular-nums">{fmtPct(segment.value / total)}</span>
          </li>
        ))}
      </ul>
    </div>
  )
}

function ActivityChart({
  series,
  resolution,
  metric,
  agentOrder,
  projectOrder,
}: {
  series: UsageBucket[]
  resolution: Resolution
  metric: 'cost' | 'tokens'
  agentOrder: string[]
  projectOrder: string[]
}) {
  const [groupBy, setGroupBy] = useState<'agent' | 'project'>('agent')
  const [hovered, setHovered] = useState<number | null>(null)
  const fmt = metric === 'tokens' ? fmtTok : fmtUsd

  const totals = series.map((bucket) => (metric === 'tokens' ? bucket.total_tokens : bucket.total_cost_usd))
  const peak = Math.max(...totals, metric === 'tokens' ? 1 : 0.01)
  const shown = hovered !== null ? series[hovered] : null

  const projectColors = useMemo(() => {
    const map = new Map<string, string>()
    projectOrder.forEach((name, idx) => map.set(name, projectColor(idx)))
    return map
  }, [projectOrder])

  const legendItems =
    groupBy === 'agent'
      ? agentOrder.map((id) => ({ id, label: agentLabel(id), color: agentColor(id) }))
      : projectOrder.map((name) => ({ id: name, label: name, color: projectColors.get(name) ?? 'var(--fg-2)' }))

  return (
    <Card className="flex min-w-0 flex-col gap-2.5 p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">
          {resolution === 'hour' ? 'Hourly activity' : 'Daily activity'}
        </span>
        <div className="flex items-center gap-2">
          {shown && hovered !== null ? (
            <span className="font-mono text-2xs text-fg-1 tabular-nums">
              {shown.label} · {fmt(totals[hovered] ?? 0)}
            </span>
          ) : (
            <span className="font-mono text-2xs text-fg-3 tabular-nums">Peak {fmt(peak)}</span>
          )}
          <Tabs
            label="chart stacking"
            tabs={[
              { id: 'agent', label: 'By agent' },
              { id: 'project', label: 'By project' },
            ]}
            value={groupBy}
            onChange={setGroupBy}
          />
        </div>
      </div>
      <div className="flex items-stretch gap-2.5">
        <div className="flex h-40 w-11 shrink-0 flex-col justify-between text-right font-mono text-mini text-fg-3 tabular-nums">
          <span>{fmt(peak)}</span>
          <span>{fmt(peak * 0.5)}</span>
          <span>{metric === 'tokens' ? '0' : '$0'}</span>
        </div>
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="relative flex h-40 items-end gap-[3px] border-b border-line">
            <div className="pointer-events-none absolute inset-x-0 top-0 border-t border-dashed border-line-subtle" />
            <div className="pointer-events-none absolute inset-x-0 top-1/2 border-t border-dashed border-line-subtle" />
            {series.map((bucket, index) => {
              const total = totals[index] ?? 0
              const heightPct = (total / peak) * 100
              const map =
                groupBy === 'agent'
                  ? metric === 'tokens'
                    ? bucket.tokens_by_agent
                    : bucket.cost_by_agent
                  : metric === 'tokens'
                    ? bucket.tokens_by_project
                    : bucket.cost_by_project
              const keysOrder = groupBy === 'agent' ? agentOrder : projectOrder
              const knownKeys = new Set(keysOrder)
              const extraKeys = Object.keys(map).filter((k) => !knownKeys.has(k))
              const parts = [...keysOrder, ...extraKeys]
                .map((key, idx) => ({
                  id: key,
                  color: groupBy === 'agent' ? agentColor(key) : (projectColors.get(key) ?? projectColor(idx)),
                  value: map[key] ?? 0,
                }))
                .filter((part) => part.value > 0)
              return (
                <div
                  key={bucket.key}
                  onMouseEnter={() => setHovered(index)}
                  onMouseLeave={() => setHovered(null)}
                  title={`${bucket.label}: ${fmt(total)}`}
                  className="flex h-full flex-1 flex-col justify-end"
                >
                  <div
                    className={cx(
                      'flex w-full flex-col-reverse overflow-hidden rounded-t-[2px] transition-opacity',
                      hovered !== null && hovered !== index && 'opacity-60',
                    )}
                    style={{ height: `${Math.max(total > 0 ? 2 : 0, heightPct)}%` }}
                  >
                    {parts.map((part) => (
                      <div key={part.id} style={{ flex: `${part.value} 1 0`, background: part.color }} />
                    ))}
                  </div>
                </div>
              )
            })}
          </div>
          <div className="flex justify-between pt-1.5 font-mono text-mini text-fg-3 tabular-nums">
            <span>{series[0]?.label ?? ''}</span>
            <span>{series[Math.floor(series.length / 2)]?.label ?? ''}</span>
            <span>{series.at(-1)?.label ?? ''}</span>
          </div>
        </div>
      </div>
      {groupBy === 'project' && legendItems.length > 0 && (
        <ul className="flex flex-wrap gap-x-4 gap-y-1 pl-14 text-2xs text-fg-2">
          {legendItems.map((item) => (
            <li key={item.id} className="flex items-center gap-1.5">
              <span aria-hidden="true" className="h-2 w-2 rounded-[2px]" style={{ background: item.color }} />
              {item.label}
            </li>
          ))}
        </ul>
      )}
    </Card>
  )
}

function PlanLimitCard({ agent, label, now }: { agent: string; label: string; now: number }) {
  const queries = useQueryClient()
  const query = useQuery({
    queryKey: keys.usage(agent, undefined),
    queryFn: () => api.usage(agent),
    enabled: !hosted(),
  })
  const refresh = useMutation({
    mutationFn: async () => {
      const fresh = await api.usage(agent, undefined, { refresh: true })
      if (fresh.limits.length === 0 && fresh.unavailable) throw new Error(fresh.unavailable)
      return fresh
    },
    onSuccess: (fresh) => {
      queries.setQueryData(keys.usage(agent, undefined), fresh)
    },
  })
  const usage = query.data
  const displayName = usage?.agent || label
  return (
    <Card className="flex flex-col gap-3 p-4">
      <div className="flex items-center gap-2">
        <span style={{ color: agentColor(agent) }}>
          <AgentMark agent={agent} name={displayName} className="h-4 w-4" />
        </span>
        <span className="font-medium text-fg-1">{displayName}</span>
      </div>
      {query.isPending ? (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-3.5 w-40" />
          <Skeleton className="h-2 w-full" />
          <Skeleton className="h-3.5 w-32" />
          <Skeleton className="h-2 w-full" />
        </div>
      ) : query.isError ? (
        <p className="text-xs text-danger">{message(query.error)}</p>
      ) : !usage || usage.limits.length === 0 ? (
        <p className="text-xs text-fg-3">{usage?.unavailable ?? `No active plan limits reported for ${displayName}.`}</p>
      ) : (
        <UsagePanel
          usage={usage}
          now={now}
          onRefresh={() => refresh.mutate()}
          refreshing={refresh.isPending}
          refreshError={refresh.isError ? message(refresh.error) : null}
        />
      )}
    </Card>
  )
}

function ModelDetailDialog({
  model,
  open,
  editable,
  onClose,
  onEditPrice,
}: {
  model: ModelUsageRow | null
  open: boolean
  editable: boolean
  onClose: () => void
  onEditPrice: (modelId: string) => void
}) {
  if (!model) return null
  const hit = cacheHitRatio(model.tokens)
  const cacheWrite = model.tokens.cache_write + model.tokens.cache_write_1h
  const perMillion = model.total_tokens > 0 ? (model.cost_usd / model.total_tokens) * 1_000_000 : 0
  const priced = model.cost_source !== 'unpriced'
  return (
    <Dialog open={open} onClose={onClose} title={model.model} wide>
      <div className="flex flex-col gap-5">
        <div className="flex items-center gap-2">
          <span style={{ color: agentColor(model.agent) }}>
            <AgentMark agent={model.agent} name={agentLabel(model.agent)} className="h-4 w-4" />
          </span>
          <span className="text-sm font-medium text-fg-1">{agentLabel(model.agent)}</span>
          {model.local && <Tag>local</Tag>}
          <span className="ml-auto font-mono text-xs text-fg-2 tabular-nums">
            {model.threads} {model.threads === 1 ? 'thread' : 'threads'} · {model.turns} {model.turns === 1 ? 'turn' : 'turns'}
          </span>
        </div>

        <KeyValue
          rows={[
            [
              'Est. cost',
              model.local
                ? '$0.00 (local)'
                : !priced
                  ? 'Unpriced'
                  : `${fmtUsd(model.cost_usd)} · ${model.cost_source === 'reported' ? 'reported' : 'API estimate'}`,
            ],
            ['Tokens', fmtTok(model.total_tokens)],
            ['Cache hit', fmtPct(hit)],
            ['Per 1M', model.local ? '$0.00' : priced ? fmtUsd(perMillion) : '—'],
          ]}
        />

        <ShareBar
          label="Tokens by type"
          segments={[
            { label: 'Input', value: model.tokens.input, color: TOKEN_COLORS.input },
            { label: 'Cache read', value: model.tokens.cache_read, color: TOKEN_COLORS.cacheRead },
            { label: 'Cache write', value: cacheWrite, color: TOKEN_COLORS.cacheWrite },
            { label: 'Thinking', value: model.tokens.reasoning, color: TOKEN_COLORS.thinking },
            {
              label: model.tokens.reasoning > 0 ? 'Other output' : 'Output',
              value: Math.max(0, model.tokens.output - model.tokens.reasoning),
              color: TOKEN_COLORS.output,
            },
          ]}
          format={fmtTok}
        />

        {priced && !model.local && (
          <ShareBar
            label="Cost by type"
            segments={[
              { label: 'Input', value: model.cost_by_type.input, color: TOKEN_COLORS.input },
              { label: 'Cache read', value: model.cost_by_type.cache_read, color: TOKEN_COLORS.cacheRead },
              { label: 'Cache write', value: model.cost_by_type.cache_write, color: TOKEN_COLORS.cacheWrite },
              { label: 'Output', value: model.cost_by_type.output, color: TOKEN_COLORS.output },
            ]}
            format={fmtUsd}
          />
        )}

        {model.projects.length > 0 && (
          <div className="flex flex-col gap-2">
            <span className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">Projects</span>
            <ul className="flex flex-col divide-y divide-line-subtle text-xs">
              {model.projects.map((p) => (
                <li key={p.id} className="flex items-center justify-between py-1.5">
                  <span className="flex items-center gap-1.5 text-fg-1">
                    <Icon name={p.is_chat ? 'comment' : 'folder'} className="h-3.5 w-3.5 text-fg-2" />
                    {p.name}
                    {p.workspace && <Tag>{p.workspace}</Tag>}
                  </span>
                  <span className="font-mono text-fg-2 tabular-nums">
                    {model.local ? '$0.00' : !priced ? '—' : fmtUsd(p.cost_usd)} · {fmtTok(p.total_tokens)}
                  </span>
                </li>
              ))}
            </ul>
          </div>
        )}

        <div className="flex items-center justify-between gap-2 border-t border-line-subtle pt-3">
          <span className="text-2xs text-fg-3">{sourceLabel(model.cost_source)}</span>
          <div className="flex items-center gap-2">
            {editable && !model.local && (
              <Button size="sm" onClick={() => onEditPrice(model.model)}>
                {priced ? 'Edit price / alias' : 'Set price'}
              </Button>
            )}
            <Button size="sm" onClick={onClose}>
              Done
            </Button>
          </div>
        </div>
      </div>
    </Dialog>
  )
}

function PricesDialog({ open, initialModel, onClose }: { open: boolean; initialModel: string | null; onClose: () => void }) {
  const queries = useQueryClient()
  const prices = useQuery({
    queryKey: keys.usagePrices,
    queryFn: api.usagePrices,
    enabled: open,
  })
  const data = prices.data

  const [targetModel, setTargetModel] = useState('')
  const [inputRate, setInputRate] = useState('')
  const [cacheReadRate, setCacheReadRate] = useState('')
  const [cacheWriteRate, setCacheWriteRate] = useState('')
  const [outputRate, setOutputRate] = useState('')
  const [aliasTo, setAliasTo] = useState('')
  const [filter, setFilter] = useState('')
  const [seededFor, setSeededFor] = useState<string | null>(null)

  const seedForm = (modelId: string, view: UsagePricesView) => {
    setTargetModel(modelId)
    const existingAlias = view.overrides.aliases[modelId] ?? ''
    const existingOverride = view.overrides.overrides[modelId]
    const bundled = view.bundled[modelId]
    setAliasTo(existingAlias)
    if (existingOverride) {
      setInputRate(String(existingOverride.input))
      setCacheReadRate(existingOverride.cache_read != null ? String(existingOverride.cache_read) : '')
      setCacheWriteRate(existingOverride.cache_write != null ? String(existingOverride.cache_write) : '')
      setOutputRate(String(existingOverride.output))
    } else if (bundled) {
      setInputRate(String(bundled.input))
      setCacheReadRate(bundled.cache_read != null ? String(bundled.cache_read) : '')
      setCacheWriteRate(bundled.cache_write != null ? String(bundled.cache_write) : '')
      setOutputRate(String(bundled.output))
    } else {
      setInputRate('')
      setCacheReadRate('')
      setCacheWriteRate('')
      setOutputRate('')
    }
  }

  const preferredModel = initialModel || data?.unpriced[0]?.model || ''
  if (open && data && seededFor !== `${preferredModel}:${data.snapshot}`) {
    setSeededFor(`${preferredModel}:${data.snapshot}`)
    if (preferredModel) seedForm(preferredModel, data)
  }

  const save = useMutation({
    mutationFn: (next: PriceOverrides) => api.setUsagePrices(next),
    onSuccess: (updated) => {
      queries.setQueryData(keys.usagePrices, updated)
      void queries.invalidateQueries({ queryKey: ['usage-overview'] })
      void queries.invalidateQueries({ queryKey: ['thread'] })
      toast('Model prices saved')
    },
    onError: (error) => {
      toast(message(error), 'danger')
    },
  })

  const bundledIds = useMemo(() => (data ? Object.keys(data.bundled).sort() : []), [data])

  const handleSave = () => {
    if (!data) return
    const key = targetModel.trim()
    if (!key) {
      toast('Enter a model id first', 'danger')
      return
    }
    const next: PriceOverrides = {
      overrides: { ...data.overrides.overrides },
      aliases: { ...data.overrides.aliases },
    }
    if (aliasTo) {
      delete next.overrides[key]
      next.aliases[key] = aliasTo
    } else {
      const parsedInput = Number(inputRate)
      const parsedOutput = Number(outputRate)
      if (!Number.isFinite(parsedInput) || parsedInput < 0 || !Number.isFinite(parsedOutput) || parsedOutput < 0) {
        toast('Input and output $/1M rates must be non-negative numbers', 'danger')
        return
      }
      const optionalRate = (raw: string): number | null => {
        if (!raw.trim()) return null
        const n = Number(raw)
        return Number.isFinite(n) && n >= 0 ? n : Number.NaN
      }
      const cr = optionalRate(cacheReadRate)
      const cw = optionalRate(cacheWriteRate)
      if ((cr !== null && Number.isNaN(cr)) || (cw !== null && Number.isNaN(cw))) {
        toast('Cache rates must be non-negative numbers', 'danger')
        return
      }
      delete next.aliases[key]
      const rate: PriceOverride = {
        input: parsedInput,
        cache_read: cr,
        cache_write: cw,
        output: parsedOutput,
      }
      next.overrides[key] = rate
    }
    save.mutate(next)
  }

  const handleRemove = (modelId: string) => {
    if (!data) return
    const next: PriceOverrides = {
      overrides: { ...data.overrides.overrides },
      aliases: { ...data.overrides.aliases },
    }
    delete next.overrides[modelId]
    delete next.aliases[modelId]
    save.mutate(next)
  }

  const tableRows = useMemo(() => {
    if (!data) return []
    const q = filter.trim().toLowerCase()
    const rows: { id: string; price: ModelPrice | PriceOverride | null; badge?: string; alias?: string }[] = []
    for (const [id, to] of Object.entries(data.overrides.aliases)) {
      rows.push({ id, price: data.bundled[to] ?? data.overrides.overrides[to] ?? null, badge: 'alias', alias: to })
    }
    for (const [id, rate] of Object.entries(data.overrides.overrides)) {
      rows.push({ id, price: rate, badge: 'custom' })
    }
    for (const id of bundledIds) {
      if (id in data.overrides.overrides || id in data.overrides.aliases) continue
      rows.push({ id, price: data.bundled[id]! })
    }
    return q ? rows.filter((r) => r.id.toLowerCase().includes(q) || r.alias?.toLowerCase().includes(q)) : rows
  }, [data, bundledIds, filter])

  const fmtRate = (v: number | null | undefined) => (v == null ? '—' : `$${v.toFixed(2)}`)
  const hasExistingOverride = Boolean(
    data &&
    targetModel.trim() &&
    (targetModel.trim() in data.overrides.overrides || targetModel.trim() in data.overrides.aliases),
  )

  return (
    <Dialog
      open={open}
      onClose={() => {
        setSeededFor(null)
        onClose()
      }}
      title="Model prices & aliases"
      wide
    >
      {prices.isPending ? (
        <div className="flex flex-col gap-3">
          <Skeleton className="h-4 w-72" />
          <Skeleton className="h-24 w-full" />
          <Skeleton className="h-40 w-full" />
        </div>
      ) : prices.isError || !data ? (
        <p className="text-xs text-danger">Couldn’t load model prices: {message(prices.error)}</p>
      ) : (
        <div className="flex flex-col gap-4">
          <p className="text-xs text-fg-2">
            Bundled snapshot ({data.snapshot} · {bundledIds.length} models) · USD per 1M tokens. Local models always count as
            $0.00.
          </p>

          {data.unpriced.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-2xs text-fg-2">Unpriced models:</span>
              {data.unpriced.map((u) => (
                <button
                  key={u.model}
                  type="button"
                  onClick={() => seedForm(u.model, data)}
                  className={cx(
                    'inline-flex items-center gap-1 rounded-sm border px-2 py-0.5 font-mono text-2xs transition-colors',
                    targetModel === u.model
                      ? 'border-warn bg-warn-tint text-warn-fg'
                      : 'border-line bg-surface-1 text-fg-1 hover:bg-surface-2',
                  )}
                >
                  {u.model}
                  <span className="text-fg-3">({fmtTok(u.tokens)})</span>
                </button>
              ))}
            </div>
          )}

          {data.editable ? (
            <div className="flex flex-col gap-2.5 rounded-md border border-line bg-surface-1 p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <label className="flex min-w-0 flex-1 flex-col gap-1 text-2xs text-fg-2">
                  Model id
                  <Input
                    value={targetModel}
                    onChange={(event) => setTargetModel(event.target.value)}
                    placeholder="e.g. glm-5.3-preview or claude-opus-4-6"
                    className="font-mono text-xs"
                  />
                </label>
                {data.unpriced.find((u) => u.model === targetModel.trim()) && (
                  <Tag tone="warn">
                    Unpriced · {fmtTok(data.unpriced.find((u) => u.model === targetModel.trim())!.tokens)} tokens
                  </Tag>
                )}
              </div>
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                <label className="flex flex-col gap-1 text-2xs text-fg-2">
                  Input $/1M
                  <Input
                    value={inputRate}
                    disabled={Boolean(aliasTo)}
                    onChange={(event) => setInputRate(event.target.value)}
                    placeholder="3.00"
                    className="font-mono text-xs"
                  />
                </label>
                <label className="flex flex-col gap-1 text-2xs text-fg-2">
                  Cache read
                  <Input
                    value={cacheReadRate}
                    disabled={Boolean(aliasTo)}
                    onChange={(event) => setCacheReadRate(event.target.value)}
                    placeholder="0.30"
                    className="font-mono text-xs"
                  />
                </label>
                <label className="flex flex-col gap-1 text-2xs text-fg-2">
                  Cache write
                  <Input
                    value={cacheWriteRate}
                    disabled={Boolean(aliasTo)}
                    onChange={(event) => setCacheWriteRate(event.target.value)}
                    placeholder="3.75"
                    className="font-mono text-xs"
                  />
                </label>
                <label className="flex flex-col gap-1 text-2xs text-fg-2">
                  Output $/1M
                  <Input
                    value={outputRate}
                    disabled={Boolean(aliasTo)}
                    onChange={(event) => setOutputRate(event.target.value)}
                    placeholder="15.00"
                    className="font-mono text-xs"
                  />
                </label>
              </div>
              <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                <label className="flex items-center gap-2 text-2xs text-fg-2">
                  <span>Or map to</span>
                  <Select value={aliasTo} onChange={(event) => setAliasTo(event.target.value)} className="text-xs">
                    <option value="">None (use custom rates)</option>
                    {bundledIds.map((id) => (
                      <option key={id} value={id}>
                        {id}
                      </option>
                    ))}
                  </Select>
                </label>
                <div className="flex items-center gap-2">
                  {hasExistingOverride && (
                    <Button size="sm" disabled={save.isPending} onClick={() => handleRemove(targetModel.trim())}>
                      Remove
                    </Button>
                  )}
                  <Button variant="primary" size="sm" disabled={save.isPending} onClick={handleSave}>
                    Save override
                  </Button>
                </div>
              </div>
            </div>
          ) : (
            <p className="rounded-md border border-line-subtle bg-surface-1 px-3 py-2 text-xs text-fg-2">
              Custom price overrides are managed from your local Silt daemon.
            </p>
          )}

          <div className="flex flex-col gap-2">
            <Input
              value={filter}
              onChange={(event) => setFilter(event.target.value)}
              placeholder="Filter bundled and custom models…"
              className="text-xs"
            />
            <div className="max-h-60 overflow-auto">
              <table className="w-full border-collapse text-xs">
                <thead className="sticky top-0 border-b border-line bg-elevated">
                  <tr>
                    <th className={cx(HEADING, 'pl-1')}>Model</th>
                    <th className={cx(HEADING, 'text-right')}>Input</th>
                    <th className={cx(HEADING, 'text-right')}>Cache R</th>
                    <th className={cx(HEADING, 'text-right')}>Cache W</th>
                    <th className={cx(HEADING, 'pr-1 text-right')}>Output</th>
                  </tr>
                </thead>
                <tbody className="font-mono tabular-nums">
                  {tableRows.map((row) => (
                    <tr
                      key={row.id}
                      onClick={() => data.editable && seedForm(row.id, data)}
                      className={cx(
                        'border-b border-line-subtle last:border-b-0',
                        data.editable && 'cursor-pointer hover:bg-surface-1',
                      )}
                    >
                      <td className="py-1.5 pr-3 pl-1 text-fg-1">
                        <span className="inline-flex flex-wrap items-center gap-1.5">
                          <span>{row.id}</span>
                          {row.badge && <Tag>{row.alias ? `→ ${row.alias}` : row.badge}</Tag>}
                        </span>
                      </td>
                      <td className="px-2 py-1.5 text-right text-fg-2">{fmtRate(row.price?.input)}</td>
                      <td className="px-2 py-1.5 text-right text-fg-2">{fmtRate(row.price?.cache_read)}</td>
                      <td className="px-2 py-1.5 text-right text-fg-2">{fmtRate(row.price?.cache_write)}</td>
                      <td className="py-1.5 pr-1 pl-2 text-right text-fg-2">{fmtRate(row.price?.output)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 border-t border-line-subtle pt-3">
            <span className="text-2xs text-fg-3">Works completely offline with bundled prices and local overrides.</span>
            <Button
              onClick={() => {
                setSeededFor(null)
                onClose()
              }}
            >
              Done
            </Button>
          </div>
        </div>
      )}
    </Dialog>
  )
}

export function UsageSettings() {
  const isHosted = hosted()
  const now = useNow()
  const workspace = useWorkspace()
  const queries = useQueryClient()

  const [metric, setMetric] = useState<Metric>('cost')
  const [period, setPeriod] = useState<Period>('30')
  const [breakdown, setBreakdown] = useState<Breakdown>('models')
  const [project, setProject] = useState('all')
  const [agentFilter, setAgentFilter] = useState('all')
  const [subagents, setSubagents] = useState(true)
  const [selectedModelId, setSelectedModelId] = useState<string | null>(null)
  const [pricesOpen, setPricesOpen] = useState(false)
  const [pricesInitialModel, setPricesInitialModel] = useState<string | null>(null)
  // Round query anchor to the minute so switching tabs doesn't churn query keys.
  const [anchorMs, setAnchorMs] = useState(() => Math.floor(Date.now() / 60_000) * 60_000)
  const [tzOffset] = useState(() => -new Date().getTimezoneOffset())

  const activeMetric: Metric = isHosted && metric === 'limits' ? 'cost' : metric
  const isTokens = activeMetric === 'tokens'
  const isLimits = activeMetric === 'limits'

  const queryParams = useMemo(() => {
    const resolution: Resolution = period === '1' ? 'hour' : 'day'
    const days = period === 'all' ? null : Number(period)
    const since_ms = days !== null ? anchorMs - days * 86_400_000 : undefined
    return {
      since_ms,
      until_ms: anchorMs + 60_000,
      tz_offset_minutes: tzOffset,
      resolution,
      workspace: isHosted ? undefined : workspaceParam(workspace),
      project: project === 'all' ? undefined : project,
      agent: agentFilter === 'all' ? undefined : agentFilter,
      include_subagents: subagents,
    }
  }, [period, anchorMs, tzOffset, isHosted, workspace, project, agentFilter, subagents])

  const overview = useQuery({
    queryKey: keys.usageOverview(queryParams),
    queryFn: () => api.usageOverview(queryParams),
    enabled: !isLimits,
    refetchInterval: (query) => (query.state.data?.indexing ? 2_000 : false),
  })

  const refresh = () => {
    if (isLimits) {
      for (const a of PLAN_LIMIT_AGENTS) {
        void queries.invalidateQueries({ queryKey: keys.usage(a.id, undefined) })
      }
      return
    }
    setAnchorMs(Math.floor(Date.now() / 60_000) * 60_000)
    void overview.refetch()
  }

  const openPricesFor = (modelId: string | null) => {
    setSelectedModelId(null)
    setPricesInitialModel(modelId)
    setPricesOpen(true)
  }

  const data = overview.data
  const loading = !isLimits && overview.isPending
  const errored = !isLimits && overview.isError && !data
  const empty = !isLimits && Boolean(data) && data!.total_tokens === 0 && !data!.indexing

  const inspected = useMemo(() => {
    if (!selectedModelId || !data) return null
    return data.models.find((m) => m.model === selectedModelId) ?? null
  }, [selectedModelId, data])

  const sortedModels = useMemo(() => {
    if (!data) return []
    return [...data.models].sort((a, b) =>
      isTokens ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd || b.total_tokens - a.total_tokens,
    )
  }, [data, isTokens])

  const sortedProjects = useMemo(() => {
    if (!data) return []
    return [...data.projects].sort((a, b) =>
      isTokens ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd || b.total_tokens - a.total_tokens,
    )
  }, [data, isTokens])

  const sortedAgents = useMemo(() => {
    if (!data) return []
    return [...data.agents].sort((a, b) =>
      isTokens ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd || b.total_tokens - a.total_tokens,
    )
  }, [data, isTokens])

  const sortedThreads = useMemo(() => {
    if (!data) return []
    return [...data.top_threads].sort((a, b) =>
      isTokens ? b.total_tokens - a.total_tokens : b.cost_usd - a.cost_usd || b.total_tokens - a.total_tokens,
    )
  }, [data, isTokens])

  const agentOrder = useMemo(() => sortedAgents.map((row) => row.agent), [sortedAgents])
  const projectOrder = useMemo(() => sortedProjects.map((row) => row.name), [sortedProjects])
  const timeColumns = useMemo(() => agentOrder.slice(0, 3), [agentOrder])

  const metricTabs: { id: Metric; label: string }[] = isHosted
    ? [
        { id: 'cost', label: 'Cost' },
        { id: 'tokens', label: 'Tokens' },
      ]
    : [
        { id: 'cost', label: 'Cost' },
        { id: 'tokens', label: 'Tokens' },
        { id: 'limits', label: 'Limits' },
      ]

  const hasFilters = project !== 'all' || agentFilter !== 'all' || !subagents

  return (
    <section aria-label="Usage" className="flex min-w-0 flex-col gap-5 pb-8" aria-busy={loading || data?.indexing || undefined}>
      <div className="flex min-h-7 flex-wrap items-center gap-x-3 gap-y-2 border-b border-line-subtle pb-3">
        <h2 className={SETTINGS_HEADING}>Usage</h2>
        {loading || data?.indexing ? (
          <span className="font-mono text-2xs text-fg-2">
            {data?.indexing && data.indexing_behind > 0
              ? `indexing ${data.indexing_behind} ${data.indexing_behind === 1 ? 'family' : 'families'}…`
              : 'indexing sessions…'}
          </span>
        ) : (
          <Tabs label="usage view" tabs={metricTabs} value={activeMetric} onChange={setMetric} />
        )}
        <div className="ml-auto flex flex-wrap items-center gap-1.5 max-sm:ml-0 max-sm:w-full max-sm:justify-between">
          {!isLimits && !loading && !errored && (
            <>
              <span className="max-sm:hidden">
                <Tabs
                  label="period"
                  tabs={[
                    { id: '1', label: '24h' },
                    { id: '7', label: '7d' },
                    { id: '30', label: '30d' },
                    { id: '90', label: '90d' },
                    { id: 'all', label: 'All' },
                  ]}
                  value={period}
                  onChange={setPeriod}
                />
              </span>
              <Select
                aria-label="period"
                value={period}
                onChange={(event) => setPeriod(event.target.value as Period)}
                className="text-xs sm:hidden"
              >
                <option value="1">24h</option>
                <option value="7">7d</option>
                <option value="30">30d</option>
                <option value="90">90d</option>
                <option value="all">All</option>
              </Select>
              <div className="flex items-center gap-1">
                <Button variant="ghost" icon="sliders" onClick={() => openPricesFor(null)} className="max-sm:hidden">
                  Prices
                </Button>
                <IconButton icon="sliders" label="Model prices" onClick={() => openPricesFor(null)} className="sm:hidden" />
                <IconButton icon="reload" label="Refresh usage" onClick={refresh} />
              </div>
            </>
          )}
          {(isLimits || loading || errored) && <IconButton icon="reload" label="Refresh usage" onClick={refresh} />}
        </div>
      </div>

      {loading ? (
        <div className="flex flex-col gap-5">
          <div className="flex gap-2">
            <Skeleton className="h-7 w-28" />
            <Skeleton className="h-7 w-20" />
            <Skeleton className="h-7 w-24" />
          </div>
          <div className="grid gap-5 lg:grid-cols-[256px_minmax(0,1fr)]">
            <div className="flex flex-col gap-3">
              <Skeleton className="h-9 w-36" />
              <Skeleton className="h-3.5 w-48" />
              <Skeleton className="mt-2 h-4 w-full" />
              <Skeleton className="h-4 w-5/6" />
              <Skeleton className="h-4 w-2/3" />
            </div>
            <Card className="flex h-52 items-end gap-2 p-4">
              {[35, 55, 25, 75, 60, 90, 45, 30, 65, 80, 50, 40, 70, 85, 30, 55].map((h, i) => (
                <span
                  key={i}
                  aria-hidden="true"
                  className="block flex-1 animate-pulse rounded-sm bg-surface-2"
                  style={{ height: `${h}%` }}
                />
              ))}
            </Card>
          </div>
          <div className="grid grid-cols-2 gap-4 border-y border-line-subtle py-4 sm:grid-cols-3 lg:grid-cols-6">
            {Array.from({ length: 6 }).map((_, i) => (
              <div key={i} className="flex flex-col gap-1.5">
                <Skeleton className="h-3 w-16" />
                <Skeleton className="h-5 w-20" />
              </div>
            ))}
          </div>
          <div className="flex flex-col gap-2.5">
            {Array.from({ length: 4 }).map((_, i) => (
              <Skeleton key={i} className="h-8 w-full" />
            ))}
          </div>
        </div>
      ) : errored ? (
        <div className="flex max-w-[760px] flex-col gap-3.5">
          <div className="flex flex-col gap-1.5 rounded-md bg-danger-tint px-4 py-3 text-sm" role="alert">
            <span className="font-medium text-danger">
              {isHosted ? 'Couldn’t read usage from the server' : 'Couldn’t read usage from this machine’s store'}
            </span>
            <span className="text-fg-1">{message(overview.error)}</span>
          </div>
          <div>
            <Button variant="primary" onClick={refresh}>
              Retry
            </Button>
          </div>
        </div>
      ) : isLimits ? (
        <div className="flex flex-col gap-4">
          <p className="text-sm text-fg-2">
            Live subscription quotas read from each signed-in agent on this machine (ADR 0095). API-key and local agents have no
            plan limits.
          </p>
          <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
            {PLAN_LIMIT_AGENTS.map((a) => (
              <PlanLimitCard key={a.id} agent={a.id} label={a.label} now={now} />
            ))}
          </div>
        </div>
      ) : empty ? (
        <div className="flex flex-col gap-4">
          {hasFilters && (
            <div className="flex flex-wrap items-center gap-2">
              <Select
                aria-label="project"
                value={project}
                onChange={(event) => setProject(event.target.value)}
                className="text-xs"
              >
                <option value="all">All projects</option>
                {data?.available_projects.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.id === 'chats' ? 'Chats (no project)' : p.name}
                  </option>
                ))}
              </Select>
              <Button
                size="sm"
                onClick={() => {
                  setProject('all')
                  setAgentFilter('all')
                  setSubagents(true)
                }}
              >
                Clear filters
              </Button>
            </div>
          )}
          <div className="max-w-[760px]">
            <EmptyState title="No usage recorded in this window">
              <p>
                {hasFilters
                  ? 'Try widening the time range or clearing the project/agent filters above.'
                  : 'Token counts and estimated API costs show here once you run an agent through Silt, or import existing sessions from this machine.'}
              </p>
              {!isHosted && !hasFilters && (
                <div className="mt-4 flex flex-wrap justify-center gap-2">
                  <Link
                    to="/"
                    className="silt-btn inline-flex items-center gap-1.5 rounded-sm border border-transparent bg-accent px-2.5 py-1 text-xs font-medium text-on-accent hover:bg-accent-hover"
                  >
                    Start a thread
                  </Link>
                  <Link
                    to="/settings/$section"
                    params={{ section: 'projects' }}
                    className="silt-btn inline-flex items-center gap-1.5 rounded-sm border border-line bg-surface-1 px-2.5 py-1 text-xs font-medium text-fg-1 hover:bg-surface-2"
                  >
                    Import sessions
                  </Link>
                </div>
              )}
            </EmptyState>
          </div>
        </div>
      ) : data ? (
        <>
          {/* Filter bar */}
          <div className="flex flex-wrap items-center gap-2">
            <Select aria-label="project" value={project} onChange={(event) => setProject(event.target.value)} className="text-xs">
              <option value="all">All projects</option>
              {data.available_projects.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.id === 'chats' ? 'Chats (no project)' : p.name}
                </option>
              ))}
            </Select>
            <div className="flex flex-wrap items-center gap-1">
              <Chip selected={agentFilter === 'all'} onClick={() => setAgentFilter('all')}>
                All agents
              </Chip>
              {data.available_agents.map((id) => (
                <Chip key={id} selected={agentFilter === id} onClick={() => setAgentFilter(id)}>
                  <span className="inline-flex items-center gap-1.5">
                    <span style={{ color: agentColor(id) }}>
                      <AgentMark agent={id} name={agentLabel(id)} className="h-3 w-3" />
                    </span>
                    <span className="max-sm:hidden">{agentLabel(id)}</span>
                  </span>
                </Chip>
              ))}
            </div>
            <label className="ml-auto inline-flex cursor-pointer items-center gap-1.5 text-xs text-fg-2 max-lg:ml-0">
              <input
                type="checkbox"
                checked={subagents}
                onChange={(event) => setSubagents(event.target.checked)}
                className="accent-accent"
              />
              Include subagents
            </label>
          </div>

          {/* Hero + Activity Chart */}
          <div className="grid items-start gap-5 lg:grid-cols-[256px_minmax(0,1fr)]">
            <div className="flex min-w-0 flex-col gap-4">
              <div>
                <p className="text-display font-semibold tracking-[-0.02em] text-fg-1 tabular-nums">
                  {isTokens ? fmtTok(data.total_tokens) : fmtUsd(data.total_cost_usd)}
                </p>
                <p className="mt-0.5 font-mono text-2xs text-fg-2 tabular-nums">
                  {data.threads} {data.threads === 1 ? 'thread' : 'threads'} · {data.turns.toLocaleString()}{' '}
                  {data.turns === 1 ? 'turn' : 'turns'}
                  {!isTokens && ' · API estimate'}
                </p>
                {!isTokens && data.unpriced_tokens > 0 && (
                  <button
                    type="button"
                    onClick={() => openPricesFor(data.unpriced_models[0]?.model ?? null)}
                    className="mt-1.5 inline-flex items-center gap-1 text-xs text-warn-fg hover:underline"
                  >
                    <Icon name="info" className="h-3.5 w-3.5" />
                    {fmtTok(data.unpriced_tokens)} unpriced tokens{!isHosted && ' · Set price'}
                  </button>
                )}
              </div>

              {/* Agent share rows */}
              <div className="flex flex-col gap-2.5">
                {sortedAgents.map((row) => {
                  const val = isTokens ? row.total_tokens : row.cost_usd
                  const denom = isTokens ? data.total_tokens : data.total_cost_usd
                  const share = denom > 0 ? val / denom : 0
                  const color = agentColor(row.agent)
                  const label = agentLabel(row.agent)
                  return (
                    <div key={row.agent} className="flex flex-col gap-1">
                      <div className="flex items-baseline justify-between gap-2 text-xs">
                        <span className="flex min-w-0 items-center gap-1.5">
                          <span style={{ color }}>
                            <AgentMark agent={row.agent} name={label} className="h-3.5 w-3.5" />
                          </span>
                          <span className="truncate font-medium text-fg-1">{label}</span>
                          <span className="shrink-0 font-mono text-mini text-fg-3 tabular-nums">{row.threads}</span>
                        </span>
                        <span className="shrink-0 font-mono text-fg-1 tabular-nums">
                          {isTokens ? fmtTok(row.total_tokens) : row.local ? '$0.00' : fmtUsd(row.cost_usd)}
                          <span className="ml-1.5 text-2xs text-fg-3">{fmtPct(share)}</span>
                        </span>
                      </div>
                      <div className="h-[3px] overflow-hidden rounded-full bg-surface-2">
                        <div
                          className="h-full rounded-full"
                          style={{ width: `${Math.max(share > 0 ? 2 : 0, share * 100)}%`, background: color }}
                        />
                      </div>
                    </div>
                  )
                })}
              </div>
            </div>

            <ActivityChart
              series={data.series}
              resolution={data.resolution}
              metric={isTokens ? 'tokens' : 'cost'}
              agentOrder={agentOrder}
              projectOrder={projectOrder}
            />
          </div>

          {/* Token & Cache strip */}
          <dl className="grid grid-cols-2 gap-x-4 gap-y-3 border-y border-line-subtle py-4 sm:grid-cols-3 lg:grid-cols-6">
            <div>
              <dt className="font-mono text-2xs text-fg-2">Processed</dt>
              <dd className="mt-0.5 text-xl font-semibold text-fg-1 tabular-nums">{fmtTok(data.total_tokens)}</dd>
            </div>
            <div>
              <dt className="font-mono text-2xs text-fg-2">Input (read)</dt>
              <dd className="mt-0.5 text-xl font-semibold text-fg-1 tabular-nums">{fmtTok(data.tokens.input)}</dd>
            </div>
            <div>
              <dt className="font-mono text-2xs text-fg-2">Cache read</dt>
              <dd className="mt-0.5 text-xl font-semibold text-fg-1 tabular-nums">{fmtTok(data.tokens.cache_read)}</dd>
              <div className="font-mono text-2xs text-ok tabular-nums">{fmtPct(cacheHitRatio(data.tokens))} hit</div>
            </div>
            <div>
              <dt className="font-mono text-2xs text-fg-2">Cache write</dt>
              <dd className="mt-0.5 text-xl font-semibold text-fg-1 tabular-nums">
                {fmtTok(data.tokens.cache_write + data.tokens.cache_write_1h)}
              </dd>
            </div>
            <div>
              <dt className="font-mono text-2xs text-fg-2">Output (written)</dt>
              <dd className="mt-0.5 text-xl font-semibold text-fg-1 tabular-nums">{fmtTok(data.tokens.output)}</dd>
              {data.tokens.reasoning > 0 && (
                <div className="font-mono text-2xs text-fg-3 tabular-nums">{fmtTok(data.tokens.reasoning)} thinking</div>
              )}
            </div>
            <div>
              <dt className="font-mono text-2xs text-fg-2">Cache savings</dt>
              <dd className="mt-0.5 text-xl font-semibold text-ok tabular-nums">{fmtUsd(data.cache_savings_usd)}</dd>
            </div>
          </dl>

          {/* Share bars */}
          <div className="grid grid-cols-1 gap-6 lg:grid-cols-2">
            {!isTokens && (
              <ShareBar
                label="Cost by type"
                segments={[
                  { label: 'Input', value: data.cost_by_type.input, color: TOKEN_COLORS.input },
                  { label: 'Cache read', value: data.cost_by_type.cache_read, color: TOKEN_COLORS.cacheRead },
                  { label: 'Cache write', value: data.cost_by_type.cache_write, color: TOKEN_COLORS.cacheWrite },
                  { label: 'Output', value: data.cost_by_type.output, color: TOKEN_COLORS.output },
                ]}
                format={fmtUsd}
              />
            )}
            <ShareBar
              label="Tokens by type"
              segments={[
                { label: 'Input', value: data.tokens.input, color: TOKEN_COLORS.input },
                { label: 'Cache read', value: data.tokens.cache_read, color: TOKEN_COLORS.cacheRead },
                {
                  label: 'Cache write',
                  value: data.tokens.cache_write + data.tokens.cache_write_1h,
                  color: TOKEN_COLORS.cacheWrite,
                },
                { label: 'Thinking', value: data.tokens.reasoning, color: TOKEN_COLORS.thinking },
                {
                  label: data.tokens.reasoning > 0 ? 'Other output' : 'Output',
                  value: Math.max(0, data.tokens.output - data.tokens.reasoning),
                  color: TOKEN_COLORS.output,
                },
              ]}
              format={fmtTok}
            />
          </div>

          {/* Breakdown tables */}
          <div className="flex flex-col gap-3">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <h3 className="text-ui font-medium text-fg-1">Breakdown</h3>
              <Tabs
                label="breakdown dimension"
                tabs={[
                  { id: 'models', label: 'Models' },
                  { id: 'projects', label: 'Projects' },
                  { id: 'agents', label: 'Agents' },
                  { id: 'threads', label: 'Threads' },
                  { id: 'time', label: data.resolution === 'hour' ? 'Hour' : 'Day' },
                ]}
                value={breakdown}
                onChange={setBreakdown}
              />
            </div>

            {breakdown === 'models' && (
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-sm">
                  <thead className="border-b border-line">
                    <tr>
                      <th className={cx(HEADING, 'w-8 pl-2')}>#</th>
                      <th className={HEADING}>Model</th>
                      <th className={cx(HEADING, 'text-right')}>Est. API cost</th>
                      <th className={cx(HEADING, 'text-right max-md:hidden')}>Read · Cached · Written</th>
                      <th className={cx(HEADING, 'text-right max-lg:hidden')}>Cache hit</th>
                      <th className={cx(HEADING, 'pr-2 text-right')}>Tokens</th>
                    </tr>
                  </thead>
                  <tbody>
                    {sortedModels.map((m, index, arr) => {
                      const peak = Math.max(...arr.map((x) => (isTokens ? x.total_tokens : x.cost_usd)), 1)
                      const value = isTokens ? m.total_tokens : m.cost_usd
                      const hit = cacheHitRatio(m.tokens)
                      const written = m.tokens.cache_write + m.tokens.cache_write_1h + m.tokens.output
                      const selected = selectedModelId === m.model
                      const color = agentColor(m.agent)
                      return (
                        <tr
                          key={`${m.agent}:${m.model}`}
                          onClick={() => setSelectedModelId(m.model)}
                          className={cx(
                            'cursor-pointer border-b border-line-subtle transition-colors',
                            selected ? 'bg-accent-tint' : 'hover:bg-surface-1',
                          )}
                        >
                          <td className="py-2.5 pr-2 pl-2 font-mono text-2xs text-fg-3 tabular-nums">{index + 1}</td>
                          <td className="px-3 py-2.5">
                            <div className="flex items-center gap-2">
                              <span style={{ color }}>
                                <AgentMark agent={m.agent} name={agentLabel(m.agent)} className="h-3.5 w-3.5" />
                              </span>
                              <span className="font-mono text-xs font-medium text-fg-1">{m.model}</span>
                              {m.local && <Tag>local</Tag>}
                            </div>
                            {value > 0 && (
                              <div className="mt-1.5 h-[2px] max-w-44 overflow-hidden rounded-full bg-surface-2">
                                <div
                                  className="h-full rounded-full"
                                  style={{ width: `${Math.max(3, (value / peak) * 100)}%`, background: color }}
                                />
                              </div>
                            )}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono text-xs whitespace-nowrap tabular-nums">
                            {m.local ? (
                              <span className="text-fg-3">$0.00</span>
                            ) : m.cost_source === 'unpriced' ? (
                              <button
                                type="button"
                                onClick={(event) => {
                                  event.stopPropagation()
                                  openPricesFor(m.model)
                                }}
                                className="text-warn-fg underline"
                              >
                                Unpriced
                              </button>
                            ) : (
                              fmtUsd(m.cost_usd)
                            )}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono text-2xs whitespace-nowrap text-fg-2 tabular-nums max-md:hidden">
                            {fmtTok(m.tokens.input)} · <span className="text-ok">{fmtTok(m.tokens.cache_read)}</span> ·{' '}
                            {fmtTok(written)}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums max-lg:hidden">
                            {fmtPct(hit)}
                          </td>
                          <td className="py-2.5 pr-2 pl-3 text-right font-mono text-xs whitespace-nowrap text-fg-1 tabular-nums">
                            {fmtTok(m.total_tokens)}
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            )}

            {breakdown === 'projects' && (
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-sm">
                  <thead className="border-b border-line">
                    <tr>
                      <th className={cx(HEADING, 'w-8 pl-2')}>#</th>
                      <th className={HEADING}>Project</th>
                      <th className={cx(HEADING, 'max-md:hidden')}>Agents</th>
                      <th className={cx(HEADING, 'text-right')}>Est. API cost</th>
                      <th className={cx(HEADING, 'text-right max-md:hidden')}>Share</th>
                      <th className={cx(HEADING, 'pr-2 text-right')}>Tokens</th>
                    </tr>
                  </thead>
                  <tbody>
                    {sortedProjects.map((p, index) => {
                      const totalMetric = sortedProjects.reduce((s, r) => s + (isTokens ? r.total_tokens : r.cost_usd), 0)
                      const val = isTokens ? p.total_tokens : p.cost_usd
                      const share = totalMetric > 0 ? val / totalMetric : 0
                      return (
                        <tr key={p.id} className="border-b border-line-subtle hover:bg-surface-1">
                          <td className="py-2.5 pr-2 pl-2 font-mono text-2xs text-fg-3 tabular-nums">{index + 1}</td>
                          <td className="px-3 py-2.5">
                            <div className="flex items-center gap-2">
                              <Icon name={p.is_chat ? 'comment' : 'folder'} className="h-3.5 w-3.5 text-fg-2" />
                              <span className="font-medium text-fg-1">{p.name}</span>
                              {p.workspace && <Tag>{p.workspace}</Tag>}
                            </div>
                          </td>
                          <td className="px-3 py-2.5 max-md:hidden">
                            <div className="flex items-center gap-1.5">
                              {p.agents.map((id) => (
                                <span key={id} style={{ color: agentColor(id) }} title={agentLabel(id)}>
                                  <AgentMark agent={id} name={agentLabel(id)} className="h-3.5 w-3.5" />
                                </span>
                              ))}
                            </div>
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono text-xs whitespace-nowrap tabular-nums">
                            {fmtUsd(p.cost_usd)}
                          </td>
                          <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums max-md:hidden">
                            {fmtPct(share)}
                          </td>
                          <td className="py-2.5 pr-2 pl-3 text-right font-mono text-xs whitespace-nowrap tabular-nums">
                            {fmtTok(p.total_tokens)}
                          </td>
                        </tr>
                      )
                    })}
                  </tbody>
                </table>
              </div>
            )}

            {breakdown === 'agents' && (
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-sm">
                  <thead className="border-b border-line">
                    <tr>
                      <th className={cx(HEADING, 'pl-2')}>Agent</th>
                      <th className={cx(HEADING, 'text-right')}>Threads</th>
                      <th className={cx(HEADING, 'text-right')}>Est. API cost</th>
                      <th className={cx(HEADING, 'text-right max-md:hidden')}>Uncached read</th>
                      <th className={cx(HEADING, 'text-right max-md:hidden')}>Cache read</th>
                      <th className={cx(HEADING, 'text-right max-lg:hidden')}>Written</th>
                      <th className={cx(HEADING, 'pr-2 text-right')}>Tokens</th>
                    </tr>
                  </thead>
                  <tbody>
                    {sortedAgents.map((row) => (
                      <tr key={row.agent} className="border-b border-line-subtle hover:bg-surface-1">
                        <td className="py-2.5 pr-3 pl-2">
                          <div className="flex items-center gap-2 font-medium text-fg-1">
                            <span style={{ color: agentColor(row.agent) }}>
                              <AgentMark agent={row.agent} name={agentLabel(row.agent)} className="h-4 w-4" />
                            </span>
                            {agentLabel(row.agent)}
                          </div>
                        </td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums">{row.threads}</td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs tabular-nums">
                          {row.local ? '$0.00' : fmtUsd(row.cost_usd)}
                        </td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums max-md:hidden">
                          {fmtTok(row.tokens.input)}
                        </td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs text-ok tabular-nums max-md:hidden">
                          {fmtTok(row.tokens.cache_read)}
                        </td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums max-lg:hidden">
                          {fmtTok(row.tokens.cache_write + row.tokens.cache_write_1h + row.tokens.output)}
                        </td>
                        <td className="py-2.5 pr-2 pl-3 text-right font-mono text-xs tabular-nums">{fmtTok(row.total_tokens)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {breakdown === 'threads' && (
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-sm">
                  <thead className="border-b border-line">
                    <tr>
                      <th className={cx(HEADING, 'pl-2')}>Thread</th>
                      <th className={cx(HEADING, 'max-md:hidden')}>Project</th>
                      <th className={cx(HEADING, 'text-right')}>Est. API cost</th>
                      <th className={cx(HEADING, 'text-right max-md:hidden')}>Turns</th>
                      <th className={cx(HEADING, 'pr-2 text-right')}>Tokens</th>
                    </tr>
                  </thead>
                  <tbody>
                    {sortedThreads.map((t) => (
                      <tr key={t.id} className="border-b border-line-subtle hover:bg-surface-1">
                        <td className="py-2.5 pr-3 pl-2">
                          <Link to="/t/$id" params={{ id: t.id }} className="group block">
                            <div className="flex items-center gap-2">
                              <span style={{ color: agentColor(t.agent) }}>
                                <AgentMark agent={t.agent} name={agentLabel(t.agent)} className="h-3.5 w-3.5" />
                              </span>
                              <span className="font-medium text-fg-1 group-hover:text-accent-fg">
                                {t.title || `Thread ${shortId(t.id)}`}
                              </span>
                            </div>
                            <div className="mt-0.5 pl-5 font-mono text-2xs text-fg-3">
                              {shortId(t.id)}
                              {t.models.length > 0 && ` · ${t.models.join(', ')}`}
                              {t.subagent_runs > 0 &&
                                ` · +${t.subagent_runs} ${t.subagent_runs === 1 ? 'subagent' : 'subagents'}`}
                            </div>
                          </Link>
                        </td>
                        <td className="px-3 py-2.5 text-xs text-fg-2 max-md:hidden">{t.project}</td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs whitespace-nowrap tabular-nums">
                          {t.local ? '$0.00' : fmtUsd(t.cost_usd)}
                        </td>
                        <td className="px-3 py-2.5 text-right font-mono text-xs text-fg-2 tabular-nums max-md:hidden">
                          {t.turns}
                        </td>
                        <td className="py-2.5 pr-2 pl-3 text-right font-mono text-xs whitespace-nowrap tabular-nums">
                          {fmtTok(t.total_tokens)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {breakdown === 'time' && (
              <div className="overflow-x-auto">
                <table className="w-full border-collapse text-sm">
                  <thead className="border-b border-line">
                    <tr>
                      <th className={cx(HEADING, 'pl-2')}>{data.resolution === 'hour' ? 'Hour' : 'Day'}</th>
                      {timeColumns.map((col, idx) => (
                        <th key={col} className={cx(HEADING, 'text-right', idx === 2 && 'max-md:hidden')}>
                          {agentLabel(col)}
                        </th>
                      ))}
                      <th className={cx(HEADING, 'text-right')}>Total</th>
                      <th className={cx(HEADING, 'pr-2 text-right')}>Tokens</th>
                    </tr>
                  </thead>
                  <tbody>
                    {[...data.series]
                      .reverse()
                      .filter((bucket) => bucket.total_tokens > 0)
                      .slice(0, 30)
                      .map((bucket) => (
                        <tr
                          key={bucket.key}
                          className="border-b border-line-subtle font-mono text-xs hover:bg-surface-1 tabular-nums"
                        >
                          <td className="py-2 pr-3 pl-2 font-sans text-fg-1">{bucket.label}</td>
                          {timeColumns.map((col, idx) => (
                            <td key={col} className={cx('px-3 py-2 text-right text-fg-2', idx === 2 && 'max-md:hidden')}>
                              {isTokens ? fmtTok(bucket.tokens_by_agent[col] ?? 0) : fmtUsd(bucket.cost_by_agent[col] ?? 0)}
                            </td>
                          ))}
                          <td className="px-3 py-2 text-right font-medium text-fg-1">{fmtUsd(bucket.total_cost_usd)}</td>
                          <td className="py-2 pr-2 pl-3 text-right text-fg-2">{fmtTok(bucket.total_tokens)}</td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            )}

            <p className="flex items-center gap-1.5 text-2xs text-fg-3">
              <Icon name="info" className="h-3.5 w-3.5" />
              Estimates reflect API list prices ({data.price_snapshot}), not your subscription bill. Click any model row for
              details.
            </p>
          </div>
        </>
      ) : null}

      <ModelDetailDialog
        model={inspected}
        open={Boolean(inspected) && !isLimits && !pricesOpen}
        editable={!isHosted}
        onClose={() => setSelectedModelId(null)}
        onEditPrice={(modelId) => openPricesFor(modelId)}
      />

      <PricesDialog
        open={pricesOpen}
        initialModel={pricesInitialModel}
        onClose={() => {
          setPricesOpen(false)
          setPricesInitialModel(null)
        }}
      />
    </section>
  )
}

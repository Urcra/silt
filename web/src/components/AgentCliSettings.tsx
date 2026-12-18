import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type AgentCliEntry, type AgentCliSource, type AgentCliVersionState } from '../api'
import { keys, message } from '../query'
import { hosted, onLan } from '../served'
import { Skeleton, Tag, cx, toast } from '../ui'

const OPTIONS: { value: AgentCliSource; label: string }[] = [
  { value: 'bundled', label: 'Bundled' },
  { value: 'installed', label: 'Installed' },
]

function rangeLabel(entry: AgentCliEntry): string | null {
  if (!entry.min_checked && !entry.max_checked) return null
  if (entry.min_checked && entry.max_checked && entry.min_checked === entry.max_checked) {
    return `checked ${entry.max_checked}`
  }
  if (entry.min_checked && entry.max_checked) {
    return `checked ${entry.min_checked}–${entry.max_checked}`
  }
  return entry.min_checked ? `min ${entry.min_checked}` : `up to ${entry.max_checked}`
}

function versionNote(state: AgentCliVersionState, cli: string) {
  switch (state.kind) {
    case 'not_found':
      return <span className="text-fg-3">{cli} not found on PATH</span>
    case 'unknown':
      return <span className="text-fg-3">{cli} found · version unreadable</span>
    case 'checked':
      return <span className="text-fg-2">installed {state.version} · checked</span>
    case 'below_min':
      return (
        <span className="text-danger">
          installed {state.version} · below minimum {state.min} (refused in Installed mode)
        </span>
      )
    case 'above_max':
      return (
        <span className="text-warn-fg">
          installed {state.version} · not checked by Silt yet (checked up to {state.max})
        </span>
      )
  }
}

/** Per-agent CLI source (Bundled vs Installed) shown in Settings › Updates (ADR 0233). */
export function AgentCliSettings() {
  const queries = useQueryClient()
  const [error, setError] = useState<string>()
  const visible = !hosted() && !onLan()
  const settings = useQuery({
    queryKey: keys.agentClis,
    queryFn: api.agentClis,
    enabled: visible,
  })
  const save = useMutation({
    mutationFn: ({ agent, source }: { agent: string; source: AgentCliSource }) => api.setAgentCliSource(agent, source),
    onMutate: () => setError(undefined),
    onSuccess: (_, { agent, source }) => {
      void queries.invalidateQueries({ queryKey: keys.agentClis })
      void queries.invalidateQueries({ queryKey: keys.agents })
      void queries.invalidateQueries({ queryKey: ['agent-update'] })
      const name = settings.data?.agents.find((entry) => entry.agent === agent)?.name ?? agent
      toast(`${name} set to ${source === 'installed' ? 'installed CLI' : 'bundled version'}`, 'ok')
    },
    onError: (failure: unknown) => setError(message(failure)),
  })

  if (!visible) return null

  return (
    <section aria-label="Agent CLIs" className="mt-2 flex flex-col gap-2.5 border-t border-line-subtle pt-4">
      <div className="flex flex-col gap-1">
        <h3 className="text-sm font-medium text-fg-1">Agent CLIs</h3>
        <p className="text-xs text-fg-2">
          Choose whether each agent runs the version Silt pinned and checked (<strong>Bundled</strong>) or the CLI on this
          machine’s <code>PATH</code> (<strong>Installed</strong>). Optional CLI update offers in New thread apply only in
          Installed mode and stop at Silt’s highest checked version.
        </p>
      </div>
      {settings.isPending ? (
        <div className="flex flex-col gap-2 rounded-md border border-line bg-elevated p-4">
          <Skeleton className="h-4 w-48" />
          <Skeleton className="h-4 w-64" />
        </div>
      ) : settings.isError ? (
        <p className="text-xs text-danger">{message(settings.error)}</p>
      ) : (
        <ul className="overflow-hidden rounded-md border border-line bg-elevated">
          {settings.data.agents.map((entry) => {
            const range = rangeLabel(entry)
            return (
              <li
                key={entry.agent}
                className="flex flex-wrap items-center justify-between gap-3 border-b border-line-subtle px-4 py-3 text-sm last:border-b-0"
              >
                <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                  <div className="flex flex-wrap items-baseline gap-2">
                    <span className="font-medium text-fg-1">{entry.name}</span>
                    <code className="font-mono text-2xs text-fg-3">{entry.cli}</code>
                    {range && <span className="text-2xs text-fg-3">· {range}</span>}
                  </div>
                  <div className="text-xs">{versionNote(entry.version_state, entry.cli)}</div>
                </div>
                {entry.has_bundled ? (
                  <div
                    role="radiogroup"
                    aria-label={`${entry.name} CLI source`}
                    className="inline-flex shrink-0 overflow-hidden rounded-sm border border-line"
                  >
                    {OPTIONS.map((option, index) => {
                      const checked = entry.source === option.value
                      return (
                        <button
                          key={option.value}
                          type="button"
                          role="radio"
                          aria-checked={checked}
                          disabled={save.isPending}
                          onClick={() => {
                            if (!checked) save.mutate({ agent: entry.agent, source: option.value })
                          }}
                          className={cx(
                            'inline-flex h-7 items-center px-2.5 text-xs font-medium whitespace-nowrap max-md:min-h-11',
                            index > 0 && 'border-l border-line',
                            checked ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
                          )}
                        >
                          {option.label}
                        </button>
                      )
                    })}
                  </div>
                ) : (
                  <Tag tone="neutral" className="shrink-0 font-sans">
                    Installed only
                  </Tag>
                )}
              </li>
            )
          })}
        </ul>
      )}
      {error && (
        <p role="alert" className="text-xs text-danger">
          {error}
        </p>
      )}
    </section>
  )
}

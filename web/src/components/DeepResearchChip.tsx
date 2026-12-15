import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { api, type Effort, type SourceScope, type WorkspaceView } from '../api'
import { keys } from '../query'
import { type DeepResearchConfig, effortHint, effortLabel, scopeHint, scopeLabel } from '../research'
import { hosted } from '../served'
import { Icon, Popover, cx } from '../ui'
import { GHOST_CHIP } from './ChipSelect'

const EFFORTS: Effort[] = ['quick', 'standard', 'thorough']

/**
 * Deep research in a composer's own row, beside the sandbox and agent chips (ADR 0219): a chip while the next prompt
 * is a research question, whose panel sets the effort, the sources and whether the plan waits for the person, and an
 * × that makes the prompt an ordinary one again.
 */
export function DeepResearchChip({
  config,
  onChange,
  onRemove,
  hasRepo,
  workspace,
  offline = false,
}: {
  config: DeepResearchConfig
  onChange: (next: DeepResearchConfig) => void
  onRemove: () => void
  hasRepo: boolean
  workspace?: WorkspaceView
  offline?: boolean
}) {
  const views = useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces, enabled: !hosted() })
  const backend = workspace?.effective.backend ?? views.data?.backends.find((known) => known.unavailable === null)?.backend
  // Unknown until the workspaces are read, when nothing is said about it.
  const sandbox = views.data ? views.data.backends.some((known) => known.backend === backend && known.unavailable === null) : null
  const localOnly = Boolean(workspace?.effective.local_only) || offline
  const scopes: SourceScope[] = hasRepo ? ['web', 'repo', 'past_reports'] : ['web', 'attachments', 'past_reports']
  const chosen = scopes.filter((scope) => config.sources.includes(scope) && !(scope === 'web' && localOnly))
  const web = chosen.includes('web')

  const toggle = (scope: SourceScope) => {
    const on = config.sources.includes(scope)
    if (on && chosen.length <= 1) return
    onChange({ ...config, sources: on ? config.sources.filter((each) => each !== scope) : [...config.sources, scope] })
  }

  return (
    <span data-testid="deep-research-chip" className="inline-flex items-center">
      <Popover
        label="deep research"
        triggerLabel={`deep research: ${effortLabel(config.effort)}`}
        triggerTitle="Deep research · the next prompt is planned, investigated in parallel and written up as a report"
        triggerValue={config.effort}
        align="right"
        triggerClassName={cx(GHOST_CHIP, 'pr-1 aria-expanded:bg-surface-2')}
        panelClassName="w-[21rem] p-1"
        trigger={
          <>
            <Icon name="compass" className="h-4 w-4 text-accent-fg" />
            <span className="max-md:hidden">Deep research</span>
            <span className="md:hidden">Research</span>
            <span className="text-fg-3">·</span>
            {effortLabel(config.effort)}
            <Icon name="chevronDown" className="h-3 w-3 text-fg-2" />
          </>
        }
      >
        {(close) => (
          <div className="flex flex-col text-sm">
            <Section>Effort</Section>
            <div role="radiogroup" aria-label="Research effort" className="flex flex-col">
              {EFFORTS.map((effort) => {
                const checked = config.effort === effort
                return (
                  <button
                    key={effort}
                    type="button"
                    role="radio"
                    aria-checked={checked}
                    onClick={() => onChange({ ...config, effort })}
                    className={cx(
                      'flex w-full items-center gap-2.5 rounded-sm px-2 py-1 text-left hover:bg-surface-2 focus:bg-surface-2 focus:outline-none max-md:min-h-11',
                      checked && 'bg-surface-2',
                    )}
                  >
                    <span className="flex min-w-0 flex-1 flex-col">
                      <span>{effortLabel(effort)}</span>
                      <span className="text-xs text-fg-3">{effortHint(effort)}</span>
                    </span>
                    {checked ? (
                      <Icon name="check" className="h-3.5 w-3.5 shrink-0 text-accent-fg" />
                    ) : (
                      <span className="h-3.5 w-3.5 shrink-0" />
                    )}
                  </button>
                )
              })}
            </div>
            <div className="my-1 border-t border-line-subtle" />
            <Section>Sources</Section>
            <div className="flex flex-col px-2 pb-1">
              {scopes.map((scope) => {
                const off = scope === 'web' && localOnly
                const on = chosen.includes(scope)
                return (
                  <label
                    key={scope}
                    title={off ? 'Off here: this workspace is Local only, or Silt is offline' : scopeHint(scope)}
                    className={cx('flex items-center gap-2 py-0.5 text-sm max-md:min-h-11', off && 'opacity-50')}
                  >
                    <input
                      type="checkbox"
                      aria-label={scopeLabel(scope)}
                      className="accent-[var(--accent)]"
                      checked={on}
                      disabled={off || (on && chosen.length <= 1)}
                      onChange={() => toggle(scope)}
                    />
                    <span className="shrink-0 whitespace-nowrap">{scopeLabel(scope)}</span>
                    <span className="min-w-0 truncate text-xs text-fg-3">{scopeHint(scope)}</span>
                  </label>
                )
              })}
            </div>
            <div className="my-1 border-t border-line-subtle" />
            <button
              type="button"
              role="switch"
              aria-checked={config.reviewPlan}
              aria-label="Review plan first"
              onClick={() => onChange({ ...config, reviewPlan: !config.reviewPlan })}
              className="flex w-full items-center gap-2.5 rounded-sm px-2 py-1 text-left hover:bg-surface-2 focus:bg-surface-2 focus:outline-none max-md:min-h-11"
            >
              <span className="flex min-w-0 flex-1 flex-col">
                <span>Review plan first</span>
                <span className="text-xs text-fg-3">The run stops at its plan, for you to edit.</span>
              </span>
              <span
                className={cx(
                  'relative h-[18px] w-[30px] shrink-0 rounded-full border transition-colors duration-100',
                  config.reviewPlan ? 'border-accent bg-accent' : 'border-line bg-surface-3',
                )}
              >
                <span
                  className={cx(
                    'absolute top-[2px] h-3 w-3 rounded-full bg-elevated shadow-raised transition-[left] duration-100',
                    config.reviewPlan ? 'left-[14px]' : 'left-[2px]',
                  )}
                />
              </span>
            </button>
            <div className="my-1 border-t border-line-subtle" />
            <p className="m-0 flex items-start gap-2 px-2 pt-1 pb-1.5 text-xs text-fg-2">
              {web && sandbox !== null && (
                <Icon
                  name={sandbox ? 'shieldCheck' : 'shieldAlert'}
                  className={cx('mt-0.5 h-3.5 w-3.5 shrink-0', sandbox ? 'text-ok' : 'text-warn-fg')}
                />
              )}
              <span className="min-w-0 flex-1">
                {web &&
                  sandbox !== null &&
                  (sandbox
                    ? "What reads the web runs in Silt's sandbox, with none of your files. "
                    : "This machine can't make Silt's sandbox, so the plan asks how to run what reads the web. ")}
                <Link
                  to="/settings/$section"
                  params={{ section: 'research' }}
                  onClick={close}
                  className="text-accent-fg hover:underline"
                >
                  Its agents, in Settings
                </Link>
              </span>
            </p>
          </div>
        )}
      </Popover>
      <button
        type="button"
        aria-label="Remove deep research"
        title="Remove deep research"
        onClick={onRemove}
        className="-ml-0.5 inline-flex h-7 w-5 items-center justify-center rounded-sm text-fg-2 hover:bg-surface-2 hover:text-fg-1 max-md:min-h-11 max-md:w-8"
      >
        <Icon name="x" className="h-3 w-3" />
      </button>
    </span>
  )
}

function Section({ children }: { children: ReactNode }) {
  return <div className="px-2 pt-1.5 pb-1 text-2xs tracking-[0.06em] text-fg-3 uppercase">{children}</div>
}

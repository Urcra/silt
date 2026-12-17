import { useState } from 'react'
import { labelEntries, type LabelOption } from '../threadLabels'
import { Icon, Input, Popover, cx } from '../ui'

/** A single `key=value` label chip (read-only or clickable filter toggle). */
export function ThreadLabelChip({
  labelKey,
  value,
  active = false,
  removable = false,
  onClick,
  className,
}: {
  labelKey: string
  value?: string
  active?: boolean
  removable?: boolean
  onClick?: () => void
  className?: string
}) {
  const text = value === undefined ? labelKey : `${labelKey}=${value}`
  const base = cx(
    'inline-flex items-center gap-0.5 rounded-sm border px-1.5 py-0.5 font-mono text-2xs leading-tight whitespace-nowrap',
    active ? 'border-accent bg-accent-tint text-accent-fg' : 'border-line bg-surface-1 text-fg-2',
    onClick && (active ? 'hover:bg-accent-tint/80' : 'hover:border-line-strong hover:bg-surface-2'),
    className,
  )
  const content = (
    <>
      <span className={active ? 'text-accent-fg' : 'text-fg-3'}>{labelKey}</span>
      {value !== undefined && (
        <>
          <span className={active ? 'text-accent-fg/70' : 'text-fg-3'}>=</span>
          <span className={active ? 'text-accent-fg' : 'text-fg-1'}>{value}</span>
        </>
      )}
      {removable && (
        <span aria-hidden="true" className="ml-0.5 text-accent-fg/80">
          ×
        </span>
      )}
    </>
  )
  if (!onClick) {
    return (
      <span className={base} title={text}>
        {content}
      </span>
    )
  }
  return (
    <button
      type="button"
      onClick={(event) => {
        event.stopPropagation()
        onClick()
      }}
      aria-label={removable ? `Remove label filter ${text}` : `Filter by label ${text}`}
      aria-pressed={removable ? undefined : active}
      title={removable ? `Remove ${text}` : `Filter by ${text}`}
      className={cx('relative z-10 cursor-pointer', base)}
    >
      {content}
    </button>
  )
}

/** Compact inline list of thread label chips with `+N` overflow badge. */
export function ThreadLabelChips({
  labels,
  limit = 3,
  active = [],
  onToggle,
  className,
}: {
  labels: Record<string, string> | undefined
  limit?: number
  active?: string[]
  onToggle?: (spec: string) => void
  className?: string
}) {
  const entries = labelEntries(labels)
  if (entries.length === 0) return null
  const shown = entries.slice(0, limit)
  const hidden = entries.length - shown.length
  const allText = entries.map(([k, v]) => `${k}=${v}`).join(', ')
  return (
    <span className={cx('inline-flex flex-wrap items-center gap-1', className)} aria-label="Thread labels">
      {shown.map(([key, value]) => {
        const spec = `${key}=${value}`
        const isActive = active.includes(spec) || active.includes(key)
        return (
          <ThreadLabelChip
            key={key}
            labelKey={key}
            value={value}
            active={isActive}
            onClick={onToggle ? () => onToggle(spec) : undefined}
          />
        )
      })}
      {hidden > 0 && (
        <span
          title={allText}
          className="inline-flex items-center rounded-sm border border-line-subtle bg-surface-1 px-1.5 py-0.5 font-mono text-2xs leading-tight text-fg-3"
        >
          +{hidden}
        </span>
      )}
    </span>
  )
}

/** Popover control for picking or typing `key=value` / `key` label filters in ThreadList. */
export function LabelFilterPopover({
  options,
  selected,
  onToggle,
  onAdd,
  onClear,
}: {
  options: LabelOption[]
  selected: string[]
  onToggle: (spec: string) => void
  onAdd: (spec: string) => void
  onClear: () => void
}) {
  const [custom, setCustom] = useState('')
  const summary = selected.length === 0 ? 'any' : selected.length === 1 ? selected[0] : `${selected.length} selected`
  const filtered = custom.trim() ? options.filter((opt) => opt.spec.toLowerCase().includes(custom.trim().toLowerCase())) : options

  return (
    <Popover
      label="Filter by label"
      triggerLabel={selected.length > 0 ? `Label filter: ${summary}` : 'Filter by label'}
      align="right"
      trigger={
        <span className="inline-flex items-center gap-1.5 font-mono text-xs">
          <span className={selected.length > 0 ? 'text-accent-fg/80' : 'text-fg-3'}>Label:</span>
          <span className={cx('max-w-36 truncate', selected.length > 0 ? 'font-medium text-accent-fg' : 'text-fg-1')}>
            {summary}
          </span>
          <span aria-hidden="true" className="text-fg-3">
            ▾
          </span>
        </span>
      }
      triggerClassName={cx(
        'inline-flex items-center rounded-sm border px-2.5 py-1 transition-colors max-md:min-h-11',
        selected.length > 0
          ? 'border-accent bg-accent-tint text-accent-fg hover:bg-accent-tint/80'
          : 'border-line bg-elevated text-fg-2 hover:bg-surface-2 hover:text-fg-1',
      )}
      panelClassName="w-64 p-2"
    >
      {(close) => (
        <div className="flex flex-col gap-2">
          <form
            onSubmit={(event) => {
              event.preventDefault()
              const trimmed = custom.trim()
              if (!trimmed) return
              onAdd(trimmed)
              setCustom('')
              close()
            }}
          >
            <Input
              aria-label="Filter or add label"
              placeholder="key=value or key"
              value={custom}
              onChange={(event) => setCustom(event.target.value)}
              className="w-full font-mono text-xs"
            />
          </form>
          {filtered.length > 0 ? (
            <ul className="flex max-h-56 flex-col gap-0.5 overflow-y-auto" role="listbox" aria-label="Available labels">
              {filtered.map((opt) => {
                const picked = selected.includes(opt.spec)
                return (
                  <li key={opt.spec}>
                    <button
                      type="button"
                      role="option"
                      aria-selected={picked}
                      onClick={() => onToggle(opt.spec)}
                      className={cx(
                        'flex w-full items-center gap-2 rounded-sm px-2 py-1 text-left font-mono text-xs hover:bg-surface-2 max-md:min-h-11',
                        picked && 'bg-accent-tint text-accent-fg',
                      )}
                    >
                      <span className="min-w-0 flex-1 truncate">
                        <span className={picked ? 'text-accent-fg/80' : 'text-fg-3'}>{opt.key}=</span>
                        <span className={picked ? 'text-accent-fg' : 'text-fg-1'}>{opt.value}</span>
                      </span>
                      <span className="shrink-0 text-2xs text-fg-3">{opt.count}</span>
                      {picked ? (
                        <Icon name="check" className="h-3.5 w-3.5 shrink-0 text-accent-fg" />
                      ) : (
                        <span className="h-3.5 w-3.5 shrink-0" />
                      )}
                    </button>
                  </li>
                )
              })}
            </ul>
          ) : (
            <p className="px-1 py-1 text-xs text-fg-3">
              {custom.trim() ? 'Press Enter to filter by this label.' : 'No labels on threads yet.'}
            </p>
          )}
          {selected.length > 0 && (
            <div className="flex justify-end border-t border-line-subtle pt-1.5">
              <button
                type="button"
                onClick={() => {
                  onClear()
                  close()
                }}
                className="text-xs text-fg-2 underline-offset-2 hover:text-fg-1 hover:underline"
              >
                Clear labels
              </button>
            </div>
          )}
        </div>
      )}
    </Popover>
  )
}

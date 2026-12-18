import { accountsOf, findAccount } from '../accounts'
import type { AccountsView, DictationEngine, Policy, Preset } from '../api'
import { PRESETS } from '../agentState'
import {
  DICTATION_ENGINES,
  KNOWN_AGENTS,
  PRESET_LABELS,
  chipTicked,
  entryName,
  ruleChips,
  splitEntry,
  toggleChip,
} from '../rules'
import { Icon, cx } from '../ui'
import { AgentMark } from './AgentMark'

/** The presets as a cap orders them, by how much goes through without asking (`silt_workspace::Preset::latitude`). */
const BY_LATITUDE: Preset[] = ['ask_for_everything', 'plan', 'ask_before_commands', 'auto', 'full_access']

/**
 * The most an agent may do without asking, as five steps (ADR 0114); Full access is no cap. A step another's rules
 * refuse stays shown, greyed, with why.
 */
export function PresetSteps({
  label,
  value,
  onChange,
  refused,
  disabled = false,
}: {
  label: string
  /** None for no cap. */
  value: Preset | null
  onChange: (cap: Preset | null) => void
  refused?: (preset: Preset) => string | undefined
  disabled?: boolean
}) {
  const cap = value ?? 'full_access'
  const chosen = PRESETS.find((preset) => preset.id === cap)
  return (
    <span className="flex min-w-0 flex-col gap-1">
      <span
        role="radiogroup"
        aria-label={label}
        className="inline-flex max-w-full self-start overflow-x-auto rounded-sm border border-line text-xs"
      >
        {BY_LATITUDE.map((id, index) => {
          const preset = PRESETS.find((candidate) => candidate.id === id)!
          const why = refused?.(id)
          return (
            <button
              key={id}
              type="button"
              role="radio"
              aria-checked={cap === id}
              aria-label={preset.label}
              title={why ?? `${preset.label}: ${preset.says}`}
              disabled={disabled || Boolean(why)}
              onClick={() => onChange(id === 'full_access' ? null : id)}
              className={cx(
                'inline-flex shrink-0 items-center gap-1.5 px-2.5 py-1 whitespace-nowrap max-md:min-h-11',
                index > 0 && 'border-l border-line',
                cap === id ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 enabled:hover:bg-surface-2',
                why && 'cursor-not-allowed text-fg-3 line-through decoration-fg-3/60',
                disabled && !why && 'cursor-default',
              )}
            >
              {cap === id && <Icon name="lock" className="h-3 w-3" />}
              {preset.short}
            </button>
          )
        })}
      </span>
      {chosen && (
        <span className="text-2xs text-fg-2">
          {chosen.label}: {chosen.says}
        </span>
      )}
    </span>
  )
}

/**
 * The cap on an agent in Silt's sandbox (ADR 0172): unset, the one outside a sandbox holds there too, and Full access
 * here is a choice of its own rather than no cap.
 */
export function SandboxedCap({
  label,
  policy,
  onChange,
  refused,
  disabled = false,
}: {
  label: string
  policy: Policy
  onChange: (cap: Preset | null) => void
  refused?: (preset: Preset) => string | undefined
  disabled?: boolean
}) {
  return (
    <span className="flex min-w-0 flex-col gap-1">
      <PresetSteps
        label={label}
        value={policy.max_preset_sandboxed ?? policy.max_preset ?? null}
        onChange={(cap) => onChange(cap ?? 'full_access')}
        refused={refused}
        disabled={disabled}
      />
      {policy.max_preset_sandboxed ? (
        !disabled && (
          <button
            type="button"
            className="self-start text-2xs text-accent-fg underline-offset-2 hover:underline"
            onClick={() => onChange(null)}
          >
            Same as outside a sandbox
          </button>
        )
      ) : (
        <span className="text-2xs text-fg-3">Same as outside a sandbox</span>
      )}
    </span>
  )
}

/** A cap in words, with the lock: `🔒 Ask before commands`, or Full access for none. */
export function CapText({ cap }: { cap: Preset | null | undefined }) {
  return (
    <span className="inline-flex items-center gap-1 whitespace-nowrap">
      <Icon name="lock" className="h-3 w-3 text-fg-3" />
      {cap ? PRESET_LABELS[cap] : 'Full access'}
    </span>
  )
}

/**
 * The agents a rule allows, by their marks; their names are in the tooltip and for a screen reader. Where it names
 * accounts, or allows every account of an agent with several on this machine, each is a line with its name (ADR 0230).
 */
export function AgentMarks({ agents, accounts }: { agents: string[] | null | undefined; accounts?: AccountsView }) {
  if (!agents) return <>Any</>
  if (agents.length === 0) return <>None</>
  const several = (key: string) => accountsOf(accounts, key).length > 1
  if (agents.some((entry) => splitEntry(entry).account !== undefined || several(entry)))
    return (
      <span className="flex flex-col gap-1">
        {agents.map((entry) => {
          const { agent, account } = splitEntry(entry)
          const found = findAccount(accounts, agent, account)
          const name = entryName(entry, () => found?.label)
          return (
            <span key={entry} className="inline-flex items-center gap-1.5">
              <AgentMark agent={agent} colour={found?.colour} className="h-3.5 w-3.5" />
              {account === undefined && several(agent) ? `${name} · every account` : name}
            </span>
          )
        })}
      </span>
    )
  const names = agents.map((entry) => entryName(entry))
  return (
    <span role="img" aria-label={names.join(', ')} title={names.join(', ')} className="inline-flex items-center gap-1.5">
      {agents.map((key) => (
        <AgentMark key={key} agent={key} className="h-3.5 w-3.5" />
      ))}
    </span>
  )
}

export const EVERY_ACCOUNT_SAYS = 'With every account of an agent ticked, accounts you add to it later are allowed here too.'

/**
 * Which of the agents Silt knows a rule allows, as chips with their marks to switch on and off. An agent with several
 * accounts on this machine has a chip for each (ADR 0230).
 */
export function AgentToggles({
  label,
  value,
  onChange,
  refused,
  disabled = false,
  accounts,
}: {
  /** Says what each chip allows, before the agent's name: `allows`, or `acme allows`. */
  label: string
  value: string[]
  onChange: (agents: string[]) => void
  refused?: (key: string, account?: string) => string | undefined
  disabled?: boolean
  accounts?: AccountsView
}) {
  return (
    <span className="flex flex-wrap gap-1.5">
      {KNOWN_AGENTS.flatMap((agent) => {
        const names = accountsOf(accounts, agent.key).map((account) => account.name)
        return ruleChips(agent.key, names).map((chip) => {
          const { account } = splitEntry(chip)
          const found = findAccount(accounts, agent.key, account)
          const on = chipTicked(value, chip)
          const why = refused?.(agent.key, account)
          return (
            <button
              key={chip}
              type="button"
              role="checkbox"
              aria-checked={on}
              aria-label={`${label} ${agent.name}${found ? ` · ${found.label}` : ''}`}
              title={why}
              disabled={disabled}
              onClick={() => onChange(toggleChip(value, chip, names))}
              className={cx(
                'inline-flex h-7 items-center gap-1.5 rounded-sm border px-2 text-xs max-md:min-h-11',
                on ? 'border-accent bg-accent-tint text-fg-1' : 'border-line text-fg-2 enabled:hover:bg-surface-2',
                why && 'border-dashed text-fg-3',
                disabled && 'cursor-default opacity-60',
              )}
            >
              <AgentMark agent={agent.key} colour={found?.colour} className={cx('h-3.5 w-3.5', why && 'opacity-50')} />
              {agent.name}
              {found && <span className="text-fg-2">· {found.label}</span>}
              {on && <Icon name="check" className="h-3 w-3 text-accent-fg" />}
            </button>
          )
        })
      })}
    </span>
  )
}

/** Each engine as a chip a rule can allow. */
export function EngineToggles({
  label,
  value,
  onChange,
  refused,
  disabled = false,
}: {
  label: string
  value: DictationEngine[]
  onChange: (engines: DictationEngine[]) => void
  refused?: (engine: DictationEngine) => string | undefined
  disabled?: boolean
}) {
  return (
    <span className="flex flex-wrap gap-1.5">
      {DICTATION_ENGINES.map(({ engine, name, icon }) => {
        const on = value.includes(engine)
        const why = refused?.(engine)
        return (
          <button
            key={engine}
            type="button"
            role="checkbox"
            aria-checked={on}
            aria-label={`${label} ${name}`}
            title={why}
            disabled={disabled}
            onClick={() => onChange(on ? value.filter((kept) => kept !== engine) : [...value, engine])}
            className={cx(
              'inline-flex h-7 items-center gap-1.5 rounded-sm border px-2 text-xs max-md:min-h-11',
              on ? 'border-accent bg-accent-tint text-fg-1' : 'border-line text-fg-2 enabled:hover:bg-surface-2',
              why && 'border-dashed text-fg-3',
              disabled && 'cursor-default opacity-60',
            )}
          >
            <Icon name={icon} className="h-3.5 w-3.5" />
            {name}
            {on && <Icon name="check" className="h-3 w-3 text-accent-fg" />}
          </button>
        )
      })}
    </span>
  )
}

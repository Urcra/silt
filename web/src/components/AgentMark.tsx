import { TINT, findAccount, useAccounts } from '../accounts'
import type { Colour } from '../api'
import { agentKey, agentName } from '../rules'
import { AGENT_LOGOS } from '../agentLogos'
import { cx } from '../ui'

/**
 * An agent shown by its mark rather than its name (ADR 0114): its logo where Silt has one, Silt's own for the local
 * agent, else its initial. `agent` is its id, key or command; `name` what it's called where that's known better.
 * Decorative unless `labelled`, as most places say the name beside it or in their own label. `colour` is the account's
 * it runs on, tinting it (ADR 0230).
 */
export function AgentMark({
  agent,
  name,
  className: given = 'h-4 w-4',
  labelled = false,
  colour,
}: {
  agent: string
  name?: string
  className?: string
  labelled?: boolean
  colour?: Colour | null
}) {
  const key = agentKey(agent)
  const called = name || agentName(agent)
  const a11y = labelled ? { role: 'img', 'aria-label': called } : { 'aria-hidden': true }
  const className = cx(given, colour && TINT[colour])
  const paths = AGENT_LOGOS[key]
  if (paths) {
    return (
      <svg viewBox="0 0 24 24" fill="currentColor" fillRule="evenodd" className={cx('shrink-0', className)} {...a11y}>
        {paths.map((d) => (
          <path key={d} d={d} clipRule="evenodd" />
        ))}
      </svg>
    )
  }
  if (key === 'local') {
    return (
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.9"
        strokeLinecap="round"
        className={cx('shrink-0', className)}
        {...a11y}
      >
        <path d="M3.5 7.25c3-2.25 6 2.25 9 0s4.5-1.5 6 0M3.5 12c3-2.25 6 2.25 9 0s4.5-1.5 6 0M3.5 16.75c3-2.25 6 2.25 9 0s4.5-1.5 6 0" />
      </svg>
    )
  }
  return (
    <span
      className={cx(
        'inline-flex shrink-0 items-center justify-center rounded-[25%] border border-current text-[0.6em] leading-none font-semibold',
        className,
      )}
      {...a11y}
    >
      {initial(called)}
    </span>
  )
}

/**
 * The mark of the agent a thread or an ask ran, tinted by the account it ran on, by its name (ADR 0230); the plain mark
 * where this machine doesn't know that account, or can't say, as in the hosted app.
 */
export function AccountMark({
  agent,
  account,
  name,
  className,
  labelled,
}: {
  agent: string
  account?: string | null
  name?: string
  className?: string
  labelled?: boolean
}) {
  const accounts = useAccounts()
  const found = findAccount(accounts.data, agent, account)
  const called = found ? `${name || agentName(agent)} · ${found.label}` : name || agentName(agent)
  return (
    <span className="inline-flex shrink-0" title={called}>
      <AgentMark agent={agent} name={called} className={className} labelled={labelled} colour={found?.colour} />
    </span>
  )
}

function initial(name: string): string {
  return (name.match(/[\p{L}\p{N}]/u)?.[0] ?? '?').toUpperCase()
}

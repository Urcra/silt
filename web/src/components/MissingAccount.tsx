import { useNavigate } from '@tanstack/react-router'
import { colourFor, labelOf } from '../accounts'
import type { AccountsView } from '../api'
import { Button } from '../ui'
import { AgentMark } from './AgentMark'

/**
 * A thread whose account this machine doesn't have (ADR 0230): its agent's conversation is in that account's home on
 * the machine it ran on, so it resumes only there. Adding the account here signs it in; another account starts primed
 * from the history.
 */
export function MissingAccountCard({
  missing,
  accounts,
  machine,
  onward,
  onContinue,
}: {
  missing: { agent: string; name: string; title: string }
  accounts: AccountsView | undefined
  /** The machine it ran on, where Silt knows. */
  machine: string | null | undefined
  /** Another account it may go on on. */
  onward: { title: string } | undefined
  onContinue: () => void
}) {
  const navigate = useNavigate()
  const label = labelOf(missing.name)
  return (
    <div
      role="group"
      aria-label="account missing"
      className="flex flex-col gap-2.5 rounded-md border border-warn bg-elevated px-3.5 py-3"
    >
      <span className="flex min-w-0 items-center gap-2 text-xs text-fg-2">
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />
        <AgentMark agent={missing.agent} colour={colourFor(accounts, missing.name)} className="h-3.5 w-3.5" />
        {missing.title} isn&apos;t on this machine
      </span>
      <p className="text-sm text-fg-1">
        This thread ran on your {label} account
        {machine ? (
          <>
            {' '}
            on <code className="font-mono">{machine}</code>
          </>
        ) : (
          ' on another machine'
        )}
        . Its conversation is in that account&apos;s folder there, so it resumes only on a {label} account.
      </p>
      <p className="text-xs text-fg-2">
        Continuing on another account starts it fresh from this thread&apos;s history, which Silt keeps.
      </p>
      <span className="flex flex-wrap gap-1.5">
        <Button
          variant="primary"
          onClick={() =>
            void navigate({
              to: '/settings/$section',
              params: { section: 'agent-accounts' },
              search: { agent: missing.agent, account: missing.name },
            })
          }
        >
          Add {label} here and sign in
        </Button>
        {onward && <Button onClick={onContinue}>Continue on {onward.title}</Button>}
      </span>
    </div>
  )
}

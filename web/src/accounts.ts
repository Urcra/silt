// Agent accounts as the web UI shows and picks them (ADR 0230). The daemon picks again at every start and refuses
// what the rules don't allow; this only shows which account a start would use.

import { useQuery } from '@tanstack/react-query'
import { type Account, type AccountView, type AccountsView, type AgentChoice, type Colour, api, type WorkspaceView } from './api'
import { keys } from './query'
import { agentKey, agentName, agentRefused } from './rules'
import { hosted } from './served'

export const DEFAULT_ACCOUNT = 'default'

export const COLOURS: { colour: Colour; name: string }[] = [
  { colour: 'slate', name: 'Slate' },
  { colour: 'olive', name: 'Olive' },
  { colour: 'rust', name: 'Rust' },
  { colour: 'honey', name: 'Honey' },
]

/** The class tinting an agent's mark in an account's colour; a `default` account keeps the plain mark. */
export const TINT: Record<Colour, string> = {
  slate: 'text-account-slate',
  olive: 'text-account-olive',
  rust: 'text-account-rust',
  honey: 'text-account-honey',
}

/** As `silt_workspace::AccountName` checks a name. */
export function nameProblem(name: string): string | undefined {
  if (!name) return 'Give it a name'
  if (name === DEFAULT_ACCOUNT) return 'Every agent has a default account already'
  if (!/^[a-z0-9][a-z0-9-]{0,31}$/.test(name)) return 'Lowercase letters, digits and dashes, at most 32, not starting with a dash'
  return undefined
}

/** This machine's accounts; none where they can't be read, as in the hosted app, which has no `/api/accounts`. */
export function useAccounts() {
  return useQuery({
    queryKey: keys.accounts,
    queryFn: api.accounts,
    enabled: !hosted(),
    retry: false,
    // A daemon from before accounts answers with something else, or not at all: no accounts then.
    select: (view) => (Array.isArray(view?.accounts) ? view : undefined),
    // A sign-in under way moves on its own: its link, its code, then signed in.
    refetchInterval: (query) => (query.state.data?.accounts?.some((account) => account.sign_in) ? 1000 : false),
  })
}

/** The accounts of `agent` (its id, key, command or name) on this machine; none where it has only its `default`. */
export function accountsOf(view: AccountsView | undefined, agent: string): AccountView[] {
  const key = agentKey(agent)
  return view?.accounts.filter((account) => account.agent === key || account.agent_name === agent) ?? []
}

export function findAccount(view: AccountsView | undefined, agent: string, name: string | null | undefined) {
  return name ? accountsOf(view, agent).find((account) => account.name === name) : undefined
}

/** An account where space allows its name: `Antigravity · Acme`. */
export function accountTitle(account: Pick<AccountView, 'agent_name' | 'label'>): string {
  return `${account.agent_name} · ${account.label}`
}

/** How rules and commands name it: `agy:acme`. */
export function accountKey(account: Pick<AccountView, 'agent' | 'name'>): string {
  return `${account.agent}:${account.name}`
}

/**
 * The account `agent` would start on in `workspace`, as `silt_workspace::Accounts::pick` decides: the one chosen, else
 * the workspace's default, else the only one allowed, else its `default`, else the first allowed. None where the agent
 * has only its `default` here, which the daemon picks without being told.
 */
export function pickAccount(
  view: AccountsView | undefined,
  agent: string,
  workspace: WorkspaceView | undefined,
  chosen?: string | null,
): string | undefined {
  const names = accountsOf(view, agent).map((account) => account.name)
  if (names.length === 0) return undefined
  const usable = (name: string | null | undefined): name is string =>
    Boolean(name && names.includes(name) && !agentRefused(workspace, agent, name))
  if (usable(chosen)) return chosen
  const preferred = workspace?.workspace.defaults.accounts?.[agentKey(agent)]
  if (usable(preferred)) return preferred
  const permitted = names.filter(usable)
  if (permitted.length === 1) return permitted[0]
  return permitted.find((name) => name === DEFAULT_ACCOUNT) ?? permitted[0]
}

/** An agent's choices with the models and modes `account` offered when it last ran, where it has run (ADR 0230). */
export function offeredOn(choice: AgentChoice | undefined, account: string | undefined): AgentChoice | undefined {
  const own = account ? choice?.accounts?.[account] : undefined
  return choice && own ? { ...choice, settings: own.settings, modes: own.modes } : choice
}

/** The colour of the person's other accounts named `name`, which a new one takes so all of `acme` match. */
export function colourFor(view: AccountsView | undefined, name: string): Colour | undefined {
  return view?.accounts.find((account) => account.name === name && account.colour)?.colour ?? undefined
}

/** `accounts.json` as the daemon keeps it, for a change to send back whole; each agent's `default` isn't kept there. */
export function savedAccounts(view: AccountsView): Account[] {
  return view.accounts.flatMap((account) => (account.stored ? [account.stored] : []))
}

/** Where a thread's account can't be found here: it ran on one this machine doesn't have (ADR 0230). */
export function missingAccount(
  view: AccountsView | undefined,
  agent: string | null | undefined,
  account: string | null | undefined,
): { agent: string; name: string; title: string } | undefined {
  if (!view || view.error || !agent || !account || account === DEFAULT_ACCOUNT) return undefined
  if (findAccount(view, agent, account)) return undefined
  const key = view.agents.find(([known, name]) => known === agentKey(agent) || name === agent)?.[0] ?? agentKey(agent)
  return { agent: key, name: account, title: `${agentName(key)} · ${labelOf(account)}` }
}

/**
 * Where a thread whose account isn't here can go on instead: another account of its agent the workspace allows, else
 * another agent's account named the same (`claude:acme` for `agy:acme`), else any agent the workspace allows. It
 * starts primed from the thread's history, as the agent's own transcript is in the missing account's home.
 */
export function continueOn(
  view: AccountsView | undefined,
  agents: { id: string; name: string }[],
  workspace: WorkspaceView | undefined,
  missing: { agent: string; name: string },
): { agent: string; account: string; title: string } | undefined {
  const allowed = (id: string, name: string) => !agentRefused(workspace, id, name)
  const named = (id: string) => {
    const listed = accountsOf(view, id)
    return listed.length > 0 ? listed.map((account) => account.name) : [DEFAULT_ACCOUNT]
  }
  const titled = (id: string, name: string) => {
    const found = findAccount(view, id, name)
    const agent = agents.find((choice) => choice.id === id)?.name ?? agentName(id)
    return { agent: id, account: name, title: found ? `${agent} · ${found.label}` : agent }
  }
  const same = agents.find((choice) => agentKey(choice.id) === missing.agent)
  if (same) {
    const preferred = workspace?.workspace.defaults.accounts?.[missing.agent]
    const name = [preferred, ...named(same.id)].find(
      (candidate): candidate is string => Boolean(candidate) && candidate !== missing.name && allowed(same.id, candidate!),
    )
    if (name) return titled(same.id, name)
  }
  const others = agents.filter((choice) => agentKey(choice.id) !== missing.agent)
  const namesake = others.find((choice) => named(choice.id).includes(missing.name) && allowed(choice.id, missing.name))
  if (namesake) return titled(namesake.id, missing.name)
  for (const choice of others) {
    const name = pickAccount(view, choice.id, workspace) ?? (allowed(choice.id, DEFAULT_ACCOUNT) ? DEFAULT_ACCOUNT : undefined)
    if (name) return titled(choice.id, name)
  }
  return undefined
}

/** A label for an account known only by its name: `acme` is Acme. */
export function labelOf(name: string): string {
  return name.charAt(0).toUpperCase() + name.slice(1)
}

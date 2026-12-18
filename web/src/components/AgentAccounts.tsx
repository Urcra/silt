import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { type FormEvent, type ReactNode, useState } from 'react'
import {
  COLOURS,
  DEFAULT_ACCOUNT,
  accountKey,
  accountTitle,
  accountsOf,
  colourFor,
  labelOf,
  nameProblem,
  pickAccount,
  savedAccounts,
  useAccounts,
} from '../accounts'
import { type Account, type AccountView, type AccountsView, type Colour, api, type Workspace, type WorkspaceView } from '../api'
import { keys, message } from '../query'
import { agentKey, agentRefused } from '../rules'
import { SETTINGS_HEADING } from '../settingsContext'
import { useWorkspace } from '../workspace'
import { Button, Dialog, Icon, Input, Menu, Popover, Select, Skeleton, Spinner, cx, toast } from '../ui'
import { SignInCard } from './Agent'
import { AgentMark } from './AgentMark'
import { READS_PLAN_USAGE } from '../usageFormat'

const SUB = 'text-xs text-fg-2'
const ROW = 'grid grid-cols-1 gap-2 border-b border-line-subtle px-4 py-3 last:border-b-0 md:grid-cols-[200px_minmax(0,1fr)]'
const CARD = 'overflow-hidden rounded-md border border-line bg-surface-1'

/** How the daemon says an agent's sign-in has only been seen inside a thread, where a chat on the account signs it in. */
const NEEDS_A_THREAD = "Silt hasn't seen how"

/** A path with the home folder as `~`, whole. */
function tilde(path: string): string {
  return path.replace(/^(\/home\/[^/]+|\/Users\/[^/]+|[A-Za-z]:\\Users\\[^\\]+)(?=[/\\]|$)/, '~')
}

function listed(names: string[]): string {
  return names.length < 2 ? (names[0] ?? '') : `${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}`
}

/** Where an account is the default, and whose rules refuse it: `Default in Acme · Personal's rules refuse it`. */
function usedWhere(account: AccountView): string {
  const parts = [
    account.default_in.length > 0 && `Default in ${listed(account.default_in)}`,
    account.refused_in.length > 0 && `${listed(account.refused_in.map((name) => `${name}'s`))} rules refuse it`,
  ].filter(Boolean)
  return parts.join(' · ') || 'Every workspace may use it'
}

const LEAD = (
  <p className="text-sm text-fg-2">
    An account is one sign-in for an agent, with a folder of its own for its settings and transcripts. Every workspace may use
    every account until its rules say otherwise: restrict your employer&apos;s to its work in{' '}
    <Link to="/settings/$section" params={{ section: 'workspaces' }} className="text-accent-fg hover:underline">
      Settings › Workspaces
    </Link>
    .
  </p>
)

/** Settings › Agent accounts (ADR 0230): each agent's accounts on this machine, their sign-ins, and adding one. */
export function AgentAccountsSettings() {
  const queries = useQueryClient()
  const navigate = useNavigate()
  const search = useSearch({ strict: false }) as { agent?: string; account?: string }
  const accounts = useAccounts()
  const [adding, setAdding] = useState(Boolean(search.agent && search.account))
  const [removing, setRemoving] = useState<AccountView>()
  const [error, setError] = useState<string>()
  // Why an account's sign-in couldn't open from here, by its key.
  const [failures, setFailures] = useState<Record<string, string | undefined>>({})
  const view = accounts.data
  const refresh = () => queries.invalidateQueries({ queryKey: keys.accounts })
  const failed = (key: string, why: string | undefined) => setFailures((was) => ({ ...was, [key]: why }))
  const signIn = (agent: string, name: string) => {
    failed(`${agent}:${name}`, undefined)
    api.accountSignIn(agent, name, null).then(
      () => void refresh(),
      (failure: unknown) => {
        failed(`${agent}:${name}`, message(failure))
        void refresh()
      },
    )
  }
  const save = async (next: Account[]) => {
    await api.setAccounts({ accounts: next })
    await refresh()
  }
  const add = (
    <Button icon="plus" onClick={() => setAdding(true)} disabled={!view || adding}>
      Add an account
    </Button>
  )
  const head = (right?: ReactNode) => (
    <div className="flex min-h-7 flex-wrap items-center gap-2.5">
      <h2 className={cx('flex-1', SETTINGS_HEADING)}>Agent accounts</h2>
      {right}
    </div>
  )
  const closeForm = () => {
    setAdding(false)
    if (search.agent || search.account)
      void navigate({ to: '/settings/$section', params: { section: 'agent-accounts' }, search: {}, replace: true })
  }

  if (accounts.isPending)
    return (
      <section aria-label="Agent accounts" aria-busy="true" className="flex flex-col gap-3.5">
        {head(
          <Button icon="plus" disabled>
            Add an account
          </Button>,
        )}
        {LEAD}
        <p role="status" className="flex items-center gap-2 text-xs text-fg-2">
          <Spinner /> Checking each account&apos;s sign-in
        </p>
        {[0, 1].map((card) => (
          <section key={card} className={CARD}>
            <Skeleton className="mx-3 mt-3 mb-2 h-4 w-32" />
            {[0, 1].map((row) => (
              <div key={row} className="flex items-start gap-3 border-t border-line-subtle px-3 py-3">
                <div className="flex min-w-0 flex-1 flex-col gap-2">
                  <Skeleton className="h-3 w-[120px]" />
                  <Skeleton className="h-3 w-[260px] max-w-full" />
                  <Skeleton className="h-3 w-[180px]" />
                </div>
                <Skeleton className="h-6 w-16" />
              </div>
            ))}
          </section>
        ))}
      </section>
    )

  const broken = accounts.isError ? message(accounts.error) : view?.error
  if (broken || !view)
    return (
      <section aria-label="Agent accounts" className="flex flex-col gap-3.5">
        {head()}
        {LEAD}
        <div role="alert" className="flex flex-col gap-2 rounded-md border border-danger bg-elevated px-3.5 py-3">
          <span className="flex items-center gap-2 text-xs text-fg-2">
            <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger" />
            Couldn&apos;t read your accounts
          </span>
          <p className="text-sm break-words text-fg-1">{broken}</p>
          <p className={SUB}>
            Until it reads, agents start on their default accounts, except in workspaces whose rules name an account, where they
            don&apos;t start. Fix the file, or remove the account it names.
          </p>
          <span className="flex flex-wrap gap-1.5">
            <Button variant="primary" onClick={() => void accounts.refetch()}>
              Try again
            </Button>
          </span>
        </div>
      </section>
    )

  const added = view.agents.some(([key]) => accountsOf(view, key).length > 0)
  const listedOf = (key: string) => {
    const all = accountsOf(view, key)
    return all.length > 0 ? all : view.only_default.filter((account) => account.agent === key)
  }
  // Your own account, not signed in here, is a line rather than a row: it's what the agent is without Silt.
  const unsignedOwn = (key: string) =>
    listedOf(key).find(
      (account) =>
        account.name === DEFAULT_ACCOUNT &&
        account.signed_in === false &&
        !account.sign_in &&
        !account.api_key &&
        !failures[accountKey(account)],
    )
  const carded = view.agents.filter(([key]) => listedOf(key).some((account) => account !== unsignedOwn(key)))
  const notSignedIn = view.agents.filter(([key]) => accountsOf(view, key).length === 0 && unsignedOwn(key))
  const form = adding && (
    <AddAccountForm
      key={`${search.agent ?? ''}:${search.account ?? ''}`}
      view={view}
      prefill={search}
      onCancel={closeForm}
      onAdd={async (account, secret) => {
        await save([...savedAccounts(view), account])
        if (secret) await api.setAccountKey(account.agent, account.name, secret)
        closeForm()
        toast(`${account.label} added`, 'ok')
        if (!account.api_key) signIn(account.agent, account.name)
      }}
    />
  )
  return (
    <section aria-label="Agent accounts" className="flex flex-col gap-3.5">
      {head(added && add)}
      {LEAD}
      {form}
      {error && <p className="text-sm text-danger">{error}</p>}
      {carded.map(([key, name]) => {
        const own = unsignedOwn(key)
        return (
          <section key={key} aria-label={`${name} accounts`} className={CARD}>
            <h3 className="flex items-center gap-2 px-3 pt-2.5 pb-1.5 font-medium">
              <AgentMark agent={key} name={name} className="h-4 w-4" />
              {name}
            </h3>
            {own && (
              <p className="px-3 pb-2 text-xs text-fg-2">
                Your own {name}, <code className="font-mono">{accountKey(own)}</code>, isn&apos;t signed in on this machine.{' '}
                <button
                  type="button"
                  onClick={() => signIn(own.agent, own.name)}
                  className="text-accent-fg underline underline-offset-2"
                >
                  Sign in
                </button>
              </p>
            )}
            <ul>
              {listedOf(key)
                .filter((account) => account !== own)
                .map((account) => (
                  <AccountRow
                    key={account.name}
                    account={account}
                    failed={failures[accountKey(account)]}
                    onFailed={(why) => failed(accountKey(account), why)}
                    onSignIn={() => signIn(account.agent, account.name)}
                    onRemove={() => setRemoving(account)}
                  />
                ))}
            </ul>
          </section>
        )
      })}
      {notSignedIn.length > 0 && (
        <p aria-label="not signed in" className={SUB}>
          Not signed in on this machine:{' '}
          {notSignedIn.map(([key, name], index) => (
            <span key={key}>
              {index > 0 && ' · '}
              {name}{' '}
              <button
                type="button"
                aria-label={`Sign in to ${name}`}
                onClick={() => signIn(key, DEFAULT_ACCOUNT)}
                className="text-accent-fg underline underline-offset-2"
              >
                Sign in
              </button>
            </span>
          ))}
        </p>
      )}
      {!added && !adding && (
        <>
          <div className="rounded-md border border-dashed border-line px-4 py-8 text-center">
            <p className="text-sm font-medium text-fg-1">Add an account to keep a second sign-in apart</p>
            <div className="mt-1 text-sm text-fg-2">
              <p>
                Each agent signs in with the folder it keeps in your home. Add another, such as your employer&apos;s Antigravity,
                then restrict it in each workspace&apos;s rules.
              </p>
              <div className="mt-4 flex flex-wrap justify-center gap-2">
                <Button variant="primary" onClick={() => setAdding(true)}>
                  Add an account
                </Button>
              </div>
            </div>
          </div>
          <p className={SUB}>
            A workspace with its own <code className="font-mono">CLAUDE_CONFIG_DIR</code>,{' '}
            <code className="font-mono">CODEX_HOME</code>, <code className="font-mono">COPILOT_HOME</code> or{' '}
            <code className="font-mono">GEMINI_CLI_HOME</code> gets an account for it here.
          </p>
        </>
      )}
      <Dialog open={Boolean(removing)} onClose={() => setRemoving(undefined)} title={`Remove ${removing?.label ?? ''}?`}>
        {removing && (
          <div className="flex flex-col gap-3">
            <p className="text-sm text-fg-1">
              Silt forgets <code className="font-mono">{accountKey(removing)}</code>. Its folder,{' '}
              <code className="font-mono break-all">{tilde(removing.home)}</code>, stays, with its sign-in and the agent&apos;s
              transcripts. Workspaces starting {removing.agent_name} on it pick another account.
            </p>
            <span className="flex justify-end gap-1.5">
              <Button onClick={() => setRemoving(undefined)}>Cancel</Button>
              <Button
                variant="danger"
                onClick={() => {
                  const gone = removing
                  setRemoving(undefined)
                  setError(undefined)
                  save(savedAccounts(view).filter((kept) => !(kept.agent === gone.agent && kept.name === gone.name))).then(
                    () => toast(`${gone.label} removed`, 'ok'),
                    (failure: unknown) => setError(message(failure)),
                  )
                }}
              >
                Remove
              </Button>
            </span>
          </div>
        )}
      </Dialog>
    </section>
  )
}

/** One account's row: its sign-in, its folder, where it's used and its plan usage; its sign-in opens inside it. */
function AccountRow({
  account,
  failed,
  onFailed: setFailed,
  onSignIn: signIn,
  onRemove,
}: {
  account: AccountView
  /** Why its sign-in couldn't open from here. */
  failed: string | undefined
  onFailed: (why: string | undefined) => void
  onSignIn: () => void
  onRemove: () => void
}) {
  const queries = useQueryClient()
  const navigate = useNavigate()
  const shown = useWorkspace()
  const workspaces = useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces })
  const choices = useQuery({ queryKey: keys.agents, queryFn: api.agents })
  const [chatting, setChatting] = useState(false)
  const refresh = () => void queries.invalidateQueries({ queryKey: keys.accounts })
  const usage = useQuery({
    queryKey: keys.usage(account.agent, undefined, account.name),
    queryFn: () => api.usage(account.agent, undefined, { account: account.name }),
    enabled: READS_PLAN_USAGE.includes(account.agent) && account.signed_in !== false && !account.api_key,
    refetchInterval: (query) => (query.state.data ? 60_000 : false),
  })
  const left =
    usage.data && usage.data.limits.length > 0
      ? Math.round(100 - Math.max(...usage.data.limits.map((limit) => limit.used_percent)))
      : undefined
  // Where the agent can only sign in inside a thread, a chat on the account does, and its card shows there.
  const signInInChat = () => {
    const agent = choices.data?.agents.find((choice) => agentKey(choice.id) === account.agent)
    const all = workspaces.data?.workspaces ?? []
    const usable = all.filter((view) => !account.refused_in.includes(view.workspace.name))
    const workspace =
      usable.find((view) => shown.kind === 'workspace' && view.workspace.id === shown.id) ??
      usable.find((view) => view.workspace.id === workspaces.data?.default) ??
      usable[0]
    if (!agent || !workspace) {
      setFailed(`No workspace here allows ${accountTitle(account)}, so no chat can start on it.`)
      return
    }
    setChatting(true)
    api
      .startAgent(agent.id, {}, { chat: true, workspace: workspace.workspace.id, account: account.name })
      .then(
        (thread) => void navigate({ to: '/t/$id', params: { id: thread } }),
        (failure: unknown) => setFailed(message(failure)),
      )
      .finally(() => setChatting(false))
  }
  const signing = account.sign_in
  const isDefault = account.name === DEFAULT_ACCOUNT
  const status = account.api_key ? (
    <Status tone="ok">{account.api_key === 'command' ? 'Signs in with a key, from a command' : 'Signs in with a key'}</Status>
  ) : signing ? (
    <Status tone="warn">Signing in</Status>
  ) : account.signed_in === true ? (
    <Status tone="ok">Signed in</Status>
  ) : account.signed_in === false ? (
    <Status tone="danger">Not signed in</Status>
  ) : (
    <Status tone="none">Silt can&apos;t tell whether it&apos;s signed in</Status>
  )
  const label = accountTitle(account)
  return (
    <li className="flex flex-col gap-2 border-t border-line-subtle px-3 py-2.5">
      <div className="flex items-start gap-3">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
            <span className="inline-flex items-center gap-1.5 text-sm font-medium text-fg-1">
              <AgentMark agent={account.agent} name={account.agent_name} colour={account.colour} className="h-4 w-4" />
              {account.label}
            </span>
            <span className="font-mono text-2xs text-fg-2">{accountKey(account)}</span>
          </span>
          <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-fg-2">{status}</span>
          <span className="font-mono text-2xs break-words text-fg-2">{tilde(account.home)}</span>
          <span className={SUB}>{usedWhere(account)}</span>
          {account.apart === 'unchecked' && !isDefault && (
            <span className="text-xs text-warn-fg">
              {account.agent} may keep this sign-in in your OS keyring, shared with its other accounts here.
            </span>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {signing ? (
            <Button onClick={() => api.cancelAccountSignIn(account.agent, account.name).finally(refresh)}>Cancel</Button>
          ) : (
            <>
              {left !== undefined && (
                <span className="font-mono text-2xs text-fg-2" title={`${account.label}'s plan usage`}>
                  {left}% left
                </span>
              )}
              {!account.api_key && account.signed_in === false && !failed && (
                <Button variant="primary" onClick={signIn}>
                  Sign in
                </Button>
              )}
              {(!account.api_key || !isDefault) && (
                <Menu
                  label={`more for ${label}`}
                  trigger={<Icon name="more" className="h-4 w-4" />}
                  items={[
                    ...(!account.api_key ? [{ label: account.signed_in ? 'Sign in again' : 'Sign in', onSelect: signIn }] : []),
                    ...(!isDefault ? [{ label: 'Remove', onSelect: onRemove, danger: true, divided: !account.api_key }] : []),
                  ]}
                />
              )}
            </>
          )}
        </div>
      </div>
      {signing && (
        <SignInCard
          asked={signing}
          agent={account.agent_name}
          account={{
            title: label,
            says: `Sign in with your ${account.label} account. The sign-in stays in this account's folder, apart from your other accounts, and Silt never reads it.`,
            signIn: (method) => api.accountSignIn(account.agent, account.name, method).finally(refresh),
            code: (code) => api.accountSignInCode(account.agent, account.name, code).finally(refresh),
            cancel: () => api.cancelAccountSignIn(account.agent, account.name).finally(refresh),
          }}
        />
      )}
      {failed && (
        <div role="alert" className="flex flex-col gap-2 rounded-md border border-warn bg-elevated px-3.5 py-3">
          <span className="flex items-center gap-2 text-xs text-fg-2">
            <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />
            {label} couldn&apos;t sign in from here
          </span>
          <p className="text-sm break-words text-fg-1">{failed}</p>
          {failed.startsWith(NEEDS_A_THREAD) && (
            <p className={SUB}>
              A chat on this account signs it in instead: the agent starts there, and asks you to sign in where it runs.
            </p>
          )}
          <span className="flex flex-wrap gap-1.5">
            {failed.startsWith(NEEDS_A_THREAD) && (
              <Button variant="primary" onClick={signInInChat} disabled={chatting}>
                Start a chat on {account.label}
              </Button>
            )}
            <Button variant="ghost" onClick={() => setFailed(undefined)}>
              Dismiss
            </Button>
          </span>
        </div>
      )}
    </li>
  )
}

function Status({ tone, children }: { tone: 'ok' | 'warn' | 'danger' | 'none'; children: ReactNode }) {
  const dot = { ok: 'bg-ok', warn: 'bg-warn', danger: 'bg-danger', none: 'bg-fg-3' }[tone]
  return (
    <span className="inline-flex items-center gap-1.5">
      <span className={cx('h-1.5 w-1.5 shrink-0 rounded-full', dot)} />
      {children}
    </span>
  )
}

type Home = 'managed' | 'folder' | 'key'

/** Add an account: its agent, name, label, where it signs in and its colour. It's allowed in every workspace. */
function AddAccountForm({
  view,
  prefill,
  onAdd,
  onCancel,
}: {
  view: AccountsView
  prefill: { agent?: string; account?: string }
  onAdd: (account: Account, secret: string | undefined) => Promise<unknown>
  onCancel: () => void
}) {
  const [agent, setAgent] = useState(
    view.agents.find(([key]) => key === prefill.agent)?.[0] ??
      view.agents.find(([key]) => key === 'agy')?.[0] ??
      view.agents[0]?.[0] ??
      '',
  )
  const [name, setName] = useState(prefill.account ?? '')
  const [label, setLabel] = useState<string>()
  const [home, setHome] = useState<Home>('managed')
  const [folder, setFolder] = useState('')
  const [keyFrom, setKeyFrom] = useState<'keyring' | 'command'>('keyring')
  const [secret, setSecret] = useState('')
  const [command, setCommand] = useState('')
  const [colour, setColour] = useState<Colour | null>()
  const [error, setError] = useState<string>()
  const [busy, setBusy] = useState(false)
  const keyOnly = view.key_only.includes(agent)
  const how: Home = keyOnly ? 'key' : home
  const shownLabel = label ?? (name ? labelOf(name) : '')
  const matching = colourFor(view, name)
  const chosenColour = colour === undefined ? (matching ?? null) : colour
  const taken = accountsOf(view, agent).some((account) => account.name === name)
  const problem = taken ? `There's an account ${agent}:${name} already` : name ? nameProblem(name) : undefined
  const managedIn = view.accounts.find((account) => account.managed)?.home.replace(/[/\\][^/\\]+[/\\][^/\\]+$/, '')
  const managedHome = `${managedIn ? tilde(managedIn) : "Silt's data, accounts"}/${agent}/${name || 'name'}`
  const ready =
    Boolean(name) &&
    !problem &&
    Boolean(shownLabel.trim()) &&
    (how !== 'folder' || Boolean(folder.trim())) &&
    (how !== 'key' || (keyFrom === 'keyring' ? Boolean(secret) : Boolean(command.trim())))
  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!ready || busy) return
    setBusy(true)
    setError(undefined)
    const account: Account = {
      agent,
      name,
      label: shownLabel.trim(),
      colour: chosenColour,
      home: how === 'folder' ? folder.trim() : null,
      api_key:
        how === 'key' ? (keyFrom === 'keyring' ? { kind: 'keyring' } : { kind: 'command', command: command.trim() }) : null,
    }
    onAdd(account, how === 'key' && keyFrom === 'keyring' ? secret : undefined)
      .catch((failure: unknown) => setError(message(failure)))
      .finally(() => setBusy(false))
  }
  const radio = (value: Home, title: string, says: ReactNode, children?: ReactNode) => (
    <label className="flex items-start gap-2 text-sm">
      <input
        type="radio"
        name="account-home"
        className="mt-1 accent-[var(--accent)]"
        checked={how === value}
        disabled={keyOnly && value !== 'key'}
        onChange={() => setHome(value)}
      />
      <span className="flex min-w-0 flex-1 flex-col gap-1">
        <span className="flex flex-col">
          <span className={cx(keyOnly && value !== 'key' && 'text-fg-3')}>{title}</span>
          <span className={SUB}>{says}</span>
        </span>
        {how === value && children}
      </span>
    </label>
  )
  return (
    <form
      aria-label="add an account"
      onSubmit={submit}
      className="overflow-hidden rounded-md border border-line-strong bg-elevated"
    >
      <h3 className="border-b border-line-subtle px-4 py-2.5 text-sm font-medium">Add an account</h3>
      <div className={ROW}>
        <span className="text-sm">Agent</span>
        <Select aria-label="agent" value={agent} onChange={(event) => setAgent(event.target.value)}>
          {view.agents.map(([key, called]) => (
            <option key={key} value={key}>
              {called}
            </option>
          ))}
        </Select>
      </div>
      <div className={ROW}>
        <span className="flex flex-col gap-0.5">
          <span className="text-sm">Name</span>
          <span className={SUB}>Lowercase, for rules and commands</span>
        </span>
        <span className="flex flex-col gap-1">
          <span className="flex items-center gap-1.5">
            <span className="font-mono text-xs text-fg-2">{agent}:</span>
            <Input
              aria-label="account name"
              aria-invalid={Boolean(problem) || undefined}
              autoComplete="off"
              spellCheck={false}
              value={name}
              onChange={(event) => setName(event.target.value.trim())}
              placeholder="acme"
              className="w-40 font-mono text-xs"
            />
          </span>
          {problem && <span className="text-xs text-danger">{problem}</span>}
        </span>
      </div>
      <div className={ROW}>
        <span className="flex flex-col gap-0.5">
          <span className="text-sm">Label</span>
          <span className={SUB}>What the picker shows</span>
        </span>
        <Input
          aria-label="account label"
          value={shownLabel}
          onChange={(event) => setLabel(event.target.value)}
          placeholder="Acme"
          className="w-64 max-w-full"
        />
      </div>
      <div className={ROW}>
        <span className="flex flex-col gap-0.5">
          <span className="text-sm">Its sign-in</span>
          <span className={SUB}>Where the agent keeps it</span>
        </span>
        <div role="radiogroup" aria-label="its sign-in" className="flex flex-col gap-2">
          {radio('managed', 'A folder Silt keeps for it', `Signs in fresh, in ${managedHome}`)}
          {radio(
            'folder',
            'A folder you already have',
            "Such as one a workspace's variables pointed at",
            <Input
              aria-label="its folder"
              value={folder}
              onChange={(event) => setFolder(event.target.value)}
              placeholder="~/.config/work/claude"
              className="font-mono text-xs"
            />,
          )}
          {radio(
            'key',
            'An API key',
            keyOnly
              ? `${view.agents.find(([key]) => key === agent)?.[1] ?? agent}'s accounts sign in only with a key`
              : 'Its model API key, rather than a sign-in',
            <span className="flex flex-col gap-1.5">
              <span
                role="radiogroup"
                aria-label="where the key is"
                className="inline-flex self-start overflow-hidden rounded-sm border border-line text-xs"
              >
                {(
                  [
                    ['keyring', 'In your OS keyring'],
                    ['command', 'From a command'],
                  ] as const
                ).map(([value, title], index) => (
                  <button
                    key={value}
                    type="button"
                    role="radio"
                    aria-checked={keyFrom === value}
                    onClick={() => setKeyFrom(value)}
                    className={cx(
                      'px-2.5 py-1 max-md:min-h-11',
                      index > 0 && 'border-l border-line',
                      keyFrom === value ? 'bg-accent-tint text-accent-fg' : 'text-fg-2 hover:bg-surface-2',
                    )}
                  >
                    {title}
                  </button>
                ))}
              </span>
              {keyFrom === 'keyring' ? (
                <Input
                  type="password"
                  aria-label="API key"
                  placeholder="Paste the key; it goes to your OS keyring"
                  autoComplete="off"
                  value={secret}
                  onChange={(event) => setSecret(event.target.value)}
                  className="font-mono text-xs"
                />
              ) : (
                <>
                  <Input
                    aria-label="command that prints the key"
                    value={command}
                    onChange={(event) => setCommand(event.target.value)}
                    placeholder="op read op://work/gemini/key"
                    className="font-mono text-xs"
                  />
                  <span className={SUB}>
                    A command that prints it, such as <code className="font-mono">op read op://work/gemini/key</code>
                  </span>
                </>
              )}
            </span>,
          )}
        </div>
      </div>
      <div className={ROW}>
        <span className="flex flex-col gap-0.5">
          <span className="text-sm">Colour</span>
          <span className={SUB}>Its icon, wherever it shows</span>
        </span>
        <span className="flex flex-col gap-1">
          <span role="radiogroup" aria-label="colour" className="flex flex-wrap gap-1.5">
            {[{ colour: null, name: 'Plain' }, ...COLOURS].map((swatch) => (
              <button
                key={swatch.name}
                type="button"
                role="radio"
                aria-checked={chosenColour === swatch.colour}
                aria-label={swatch.name}
                title={swatch.name}
                onClick={() => setColour(swatch.colour)}
                className={cx(
                  'inline-flex h-7 w-7 items-center justify-center rounded-md border border-line max-md:h-11 max-md:w-11',
                  chosenColour === swatch.colour
                    ? 'border-line-strong bg-surface-2 shadow-[inset_0_0_0_1px_var(--border-strong)]'
                    : 'hover:bg-surface-2',
                )}
              >
                <AgentMark agent={agent} colour={swatch.colour} className="h-4 w-4" />
              </button>
            ))}
          </span>
          {matching && colour === undefined && (
            <span className={SUB}>
              {COLOURS.find((each) => each.colour === matching)?.name}, as your other <code className="font-mono">{name}</code>{' '}
              accounts are.
            </span>
          )}
        </span>
      </div>
      {error && <p className="border-b border-line-subtle px-4 py-2 text-sm break-words text-danger">{error}</p>}
      <div className="flex flex-wrap items-center gap-1.5 px-4 py-2.5">
        <span className="mr-auto text-xs text-fg-2">Every workspace may use it until its rules say otherwise.</span>
        <Button onClick={onCancel}>Cancel</Button>
        <Button type="submit" variant="primary" disabled={!ready || busy}>
          {how === 'key' ? 'Add' : 'Add and sign in'}
        </Button>
      </div>
    </form>
  )
}

/** Picks one of an agent's accounts, as a select would, with each one's tinted mark and key. */
export function AccountPicker({
  label,
  accounts,
  value,
  onChange,
}: {
  label: string
  accounts: AccountView[]
  value: string | undefined
  onChange: (name: string) => void
}) {
  const chosen = accounts.find((account) => account.name === value)
  const face = (account: AccountView) => (
    <>
      <AgentMark agent={account.agent} name={account.agent_name} colour={account.colour} className="h-3.5 w-3.5" />
      <span className="truncate">{account.label}</span>
      <span className="font-mono text-2xs text-fg-2">{accountKey(account)}</span>
    </>
  )
  return (
    <Popover
      label={label}
      triggerLabel={label}
      triggerValue={value}
      className="relative block w-full min-w-0"
      triggerClassName="relative inline-flex w-full min-w-0 items-center gap-2 rounded-sm border border-line bg-elevated py-1 pr-7 pl-2 text-left text-sm text-fg-1 hover:border-line-strong max-md:min-h-11 max-md:text-base"
      panelClassName="w-80 p-1"
      trigger={
        <>
          {chosen ? face(chosen) : <span className="text-fg-3">Pick an account</span>}
          <Icon name="chevronDown" className="pointer-events-none absolute top-1/2 right-2 h-3 w-3 -translate-y-1/2 text-fg-2" />
        </>
      }
    >
      {(close) => (
        <div role="listbox" aria-label={label} className="flex flex-col">
          {accounts.map((account) => (
            <button
              key={account.name}
              type="button"
              role="option"
              aria-selected={account.name === value}
              onClick={() => {
                close()
                onChange(account.name)
              }}
              className={cx(
                'flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-left text-sm text-fg-1 hover:bg-surface-2 focus:bg-surface-2 focus:outline-none max-md:min-h-11',
                account.name === value && 'bg-surface-2',
              )}
            >
              {face(account)}
              <span className="flex-1" />
              {account.name === value && <Icon name="check" className="h-3.5 w-3.5 shrink-0 text-accent-fg" />}
            </button>
          ))}
        </div>
      )}
    </Popover>
  )
}

/**
 * Settings › Workspaces' Agent accounts (ADR 0230): the account each agent with several starts on in the workspace.
 * Accounts its rules refuse aren't offered.
 */
export function WorkspaceAccounts({
  workspace,
  view,
  onChange,
}: {
  workspace: Workspace
  view: WorkspaceView | undefined
  onChange: (accounts: { [agent: string]: string }) => void
}) {
  const accounts = useAccounts().data
  const agents = [...new Set(accounts?.accounts.map((account) => account.agent) ?? [])]
  const defaults = workspace.defaults.accounts ?? {}
  if (!accounts || agents.length === 0) return null
  return (
    <section aria-label="Agent accounts" className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">Agent accounts</h3>
      <div className="overflow-hidden rounded-md border border-line bg-elevated">
        {agents.map((key) => {
          const all = accountsOf(accounts, key)
          const offered = all.filter((account) => !agentRefused(view, key, account.name))
          const refused = all.filter((account) => agentRefused(view, key, account.name))
          const value =
            (offered.some((account) => account.name === defaults[key]) ? defaults[key] : undefined) ??
            pickAccount(accounts, key, view)
          const chosen = offered.find((account) => account.name === value)
          const name = all[0]?.agent_name ?? key
          return (
            <div key={key} className={ROW}>
              <span className="flex items-center gap-2 text-sm">
                <AgentMark agent={key} name={name} className="h-3.5 w-3.5" />
                {name}
              </span>
              <span className="flex min-w-0 flex-col gap-1">
                {offered.length > 0 ? (
                  <AccountPicker
                    label={`${name} account in ${workspace.name}`}
                    accounts={offered}
                    value={value}
                    onChange={(picked) => onChange({ ...defaults, [key]: picked })}
                  />
                ) : (
                  <span className="text-sm text-warn-fg">
                    {workspace.name}&apos;s rules allow none of {name}&apos;s accounts
                  </span>
                )}
                {refused.length > 0 && offered.length > 0 && (
                  <span className={SUB}>
                    {listed(refused.map((account) => account.label))} {refused.length === 1 ? "isn't" : "aren't"} offered:{' '}
                    {workspace.name}&apos;s rules allow only{' '}
                    {offered.map((account, index) => (
                      <span key={account.name}>
                        {index > 0 && ', '}
                        <code className="font-mono">{accountKey(account)}</code>
                      </span>
                    ))}
                    .
                  </span>
                )}
                {chosen?.signed_in === false && !chosen.api_key && (
                  <span className="flex items-center gap-1.5 text-xs text-fg-2">
                    <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger" />
                    Not signed in on this machine.
                    <Link
                      to="/settings/$section"
                      params={{ section: 'agent-accounts' }}
                      className="text-accent-fg underline underline-offset-2"
                    >
                      Sign in
                    </Link>
                  </span>
                )}
              </span>
            </div>
          )
        })}
      </div>
      <p className={SUB}>
        New threads in {workspace.name} start on these accounts. The rules below say which accounts its agents may use at all.
      </p>
    </section>
  )
}

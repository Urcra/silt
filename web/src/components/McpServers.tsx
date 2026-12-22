import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link, useNavigate, useSearch } from '@tanstack/react-router'
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from 'react'
import {
  api,
  type ConnectorTool,
  type Importable,
  type McpServer,
  type McpServerView,
  type Probe,
  type Rule,
  type WorkspacesView,
} from '../api'
import { RESERVED, agentNameOk, asName, guessName, hostOf, isRemote, targetOf, words } from '../mcpServers'
import { useNow } from '../now'
import { keys, message } from '../query'
import type { SettingsSearch } from '../router'
import { agoWithSuffix } from '../time'
import {
  Banner,
  Button,
  Chip,
  Dialog,
  Dot,
  type DotTone,
  EmptyState,
  Icon,
  type IconName,
  Input,
  Kbd,
  Select,
  Skeleton,
  Spinner,
  Switch,
  Tag,
  buttonClass,
  cx,
  toast,
} from '../ui'
import { useWorkspace } from '../workspace'
import { Page } from './Page'

const SUB = 'text-xs text-fg-2'
const ROW = 'grid grid-cols-1 gap-2 border-b border-line-subtle px-4 py-3 last:border-b-0 md:grid-cols-[180px_minmax(0,1fr)]'
const BOX = 'overflow-hidden rounded-md border border-line bg-elevated'
const GROUP = 'font-mono text-2xs tracking-[0.14em] text-fg-2 uppercase'
const CLIENT_DOCUMENT = 'urcra.github.io/silt/oauth/client.json'
const SIGN_IN_POLL_MS = 1500

const RULES: { value: Rule; label: string }[] = [
  { value: 'allow', label: 'Allowed' },
  { value: 'ask', label: 'Asked' },
  { value: 'never', label: 'Never' },
]

const EMPTY: McpServer = {
  name: '',
  command: null,
  args: [],
  url: null,
  header_env: {},
  header_secret: [],
  pass_env: [],
  pages: {},
  workspaces: [],
  rules: {},
  oauth: null,
  sandboxed: false,
  hosts: [],
}

function list(text: string): string[] {
  return text
    .split(/[\s,]+/)
    .map((item) => item.trim())
    .filter(Boolean)
}

function count(n: number): string {
  return n === 1 ? '1 tool' : `${n} tools`
}

/** What a server's dot and line say about it. */
function status(view: McpServerView): { tone: DotTone; said: string; action?: string } {
  const server = view.server
  if (view.unavailable) return { tone: 'danger', said: view.unavailable }
  switch (view.sign_in.state) {
    case 'expired':
      return { tone: 'warn', said: 'Sign-in expired', action: 'Sign in again' }
    case 'needed':
      return { tone: 'warn', said: 'Needs signing in', action: 'Sign in' }
    case 'signed_in':
      return { tone: 'ok', said: view.sign_in.account ? `Signed in as ${view.sign_in.account}` : 'Signed in' }
    case 'not_needed':
      if (server.url) return { tone: 'ok', said: server.header_secret.length ? 'Token in the keyring' : 'No sign-in needed' }
      return { tone: 'ok', said: server.sandboxed ? 'Runs in its own sandbox' : 'Outside the sandbox, as you' }
  }
}

/** The mono line under a server's name: where it is, and how Silt reaches it. */
function details(view: McpServerView, now: number): string[] {
  const server = view.server
  if (server.url) {
    if (view.sign_in.state === 'signed_in' && view.sign_in.refreshed_ms !== null)
      return [`OAuth, refreshed ${agoWithSuffix(view.sign_in.refreshed_ms, now)}`]
    if (server.oauth) return ['OAuth']
    return server.header_secret.length ? [`${server.header_secret.join(', ')} in the keyring`] : []
  }
  return [
    ...(server.sandboxed && server.hosts.length ? [`reaches ${server.hosts.join(', ')}`] : []),
    ...(server.pass_env.length ? [`gets ${server.pass_env.join(', ')}`] : []),
  ]
}

function useSave() {
  const queries = useQueryClient()
  return (server: McpServer, previous = server.name) =>
    api.putMcpServer(server, previous).then(
      () => void queries.invalidateQueries({ queryKey: keys.mcpServers }),
      (failure: unknown) => toast(message(failure), 'danger'),
    )
}

/** Starts signing in to a server, opening the authorization page in the browser. */
function signIn(name: string) {
  api.mcpSignIn(name).then(
    (url) => void window.open(url, '_blank', 'noopener'),
    (failure: unknown) => toast(message(failure), 'danger'),
  )
}

function useWorkspaces() {
  return useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces })
}

/** Why Silt's sandbox can't be made here, once that's known. */
function noSandbox(view: WorkspacesView | undefined): string | null {
  const backends = view?.backends ?? []
  if (!backends.length || backends.some((backend) => backend.unavailable === null)) return null
  return backends[0]!.unavailable
}

/** One chip per workspace, each a switch for whether its agents get the server. */
function WorkspaceChips({ on, onChange, label }: { on: string[]; onChange: (next: string[]) => void; label: string }) {
  const workspaces = useWorkspaces()
  const all = (workspaces.data?.workspaces ?? []).map((view) => view.workspace)
  const every = on.includes('*')
  return (
    <span className="flex flex-wrap items-center gap-1.5">
      {all.map((workspace) => {
        const selected = every || on.includes(workspace.id)
        return (
          <Chip
            key={workspace.id}
            selected={selected}
            className="max-md:min-h-11 max-md:px-3"
            aria-label={`${label} in ${workspace.name}`}
            onClick={() => {
              const ids = every ? all.map((each) => each.id) : on
              onChange(selected ? ids.filter((id) => id !== workspace.id) : [...ids, workspace.id])
            }}
          >
            {workspace.name}
          </Chip>
        )
      })}
    </span>
  )
}

/** What a server, an import or a link starts Add a server with. */
interface Seed {
  name: string
  target: string
  server?: McpServer
  /** The server it changes, rather than adding one. */
  previous?: string
}

/** Settings › Plugins › MCP servers (ADR 0224). */
export function McpServersTab() {
  const search = useSearch({ strict: false }) as SettingsSearch
  const navigate = useNavigate()
  const servers = useQuery({ queryKey: keys.mcpServers, queryFn: api.mcpServers })
  const linked = search.add || search.target ? { name: search.add ?? '', target: search.target ?? '' } : null
  const [adding, setAdding] = useState<Seed | null>(linked)
  const [importing, setImporting] = useState(false)
  const views = servers.data ?? []
  const closeAdding = () => {
    setAdding(null)
    if (linked) void navigate({ to: '/settings/$section', params: { section: 'plugins' }, search: {}, replace: true })
  }
  const add = () => setAdding({ name: '', target: '' })
  return (
    <>
      <p className="text-sm text-fg-2">
        Choose which workspaces can use each server. Select “Off by default” in a server’s settings to add it only in selected
        threads. Artifact pages have their own permissions.
      </p>
      {!(servers.isSuccess && views.length === 0) && (
        <div className="flex flex-wrap items-center gap-2">
          <Button variant="primary" icon="plus" className="max-md:flex-1 max-md:justify-center" onClick={add}>
            Add a server
          </Button>
          <Button icon="download" aria-label="Import from your agents" onClick={() => setImporting(true)}>
            <span className="max-md:hidden">Import from your agents</span>
            <span className="md:hidden">Import</span>
          </Button>
          <span className="ml-auto text-xs text-fg-2 max-md:hidden">
            Tokens stay in this machine's keyring; agents never see them.
          </span>
        </div>
      )}
      {servers.isPending && (
        <div className="flex flex-col gap-2">
          <Skeleton className="h-[86px]" />
          <Skeleton className="h-[86px]" />
          <Skeleton className="h-[86px]" />
        </div>
      )}
      {servers.isError && (
        <Banner tone="danger" urgent>
          MCP servers couldn't be read: {message(servers.error)}. Check the daemon in{' '}
          <Link to="/settings/$section" params={{ section: 'daemons' }} className="underline">
            Settings › Daemons
          </Link>
          , or run <code className="font-mono">silt daemon logs</code>.
        </Banner>
      )}
      {views.length > 0 && (
        <div className={BOX} aria-label="MCP servers">
          {views.map((view) => (
            <ServerRow key={view.server.name} view={view} />
          ))}
        </div>
      )}
      {servers.isSuccess && views.length === 0 && (
        <>
          <EmptyState title="Add an MCP server to give your agents its tools">
            Paste its URL or the command that starts it. Silt signs in for you and keeps the token.
            <span className="mt-3 flex justify-center">
              <Button variant="primary" icon="plus" onClick={add}>
                Add a server
              </Button>
            </span>
          </EmptyState>
          <FoundInAgents onUse={setAdding} />
        </>
      )}
      {adding && <AddServer seed={adding} onClose={closeAdding} />}
      <ImportDialog
        open={importing}
        onClose={() => setImporting(false)}
        onUse={(seed) => {
          setImporting(false)
          setAdding(seed)
        }}
      />
    </>
  )
}

function seedOf(found: Importable): Seed {
  return { name: found.server.name, target: targetOf(found.server), server: found.server }
}

function useImportable() {
  return useQuery({ queryKey: keys.mcpImportable, queryFn: api.importableMcpServers })
}

/** The servers agents' own configuration names, shown while none is set up here. */
function FoundInAgents({ onUse }: { onUse: (seed: Seed) => void }) {
  const importable = useImportable()
  const found = (importable.data ?? []).filter((each) => !each.already)
  if (!found.length) return null
  return (
    <div className="flex flex-col gap-2">
      <p className={GROUP}>Already in your agents' configuration</p>
      <div className={BOX}>
        {found.map((each) => (
          <ImportableRow key={`${each.agent}:${each.server.name}`} found={each} onUse={onUse} />
        ))}
      </div>
    </div>
  )
}

function ImportableRow({ found, onUse }: { found: Importable; onUse: (seed: Seed) => void }) {
  const remote = Boolean(found.server.url)
  const file = found.path.split(/[\\/]/).pop()
  return (
    <div className="flex flex-col gap-1.5 border-b border-line-subtle px-4 py-3 last:border-b-0">
      <span className="flex flex-wrap items-center gap-2">
        <span className="font-medium text-fg-1">{found.server.name}</span>
        <Tag tone={remote ? 'info' : 'neutral'}>{remote ? 'Remote' : 'Local'}</Tag>
        <span className={SUB}>
          in {found.agent}'s <code className="font-mono">{file}</code>
        </span>
        <span className="ml-auto">
          {found.already ? (
            <Tag>set up already</Tag>
          ) : (
            <Button size="sm" onClick={() => onUse(seedOf(found))}>
              Use in Silt
            </Button>
          )}
        </span>
      </span>
      <span className="truncate font-mono text-2xs text-fg-2">
        {[targetOf(found.server), ...(found.server.pass_env.length ? [`gets ${found.server.pass_env.join(', ')}`] : [])].join(
          ' · ',
        )}
      </span>
    </div>
  )
}

function ImportDialog({ open, onClose, onUse }: { open: boolean; onClose: () => void; onUse: (seed: Seed) => void }) {
  const importable = useQuery({ queryKey: keys.mcpImportable, queryFn: api.importableMcpServers, enabled: open })
  const found = importable.data ?? []
  return (
    <Dialog open={open} onClose={onClose} title="Import from your agents">
      <div className="flex flex-col gap-3">
        <p className={SUB}>
          The servers Claude Code, Antigravity, Gemini, Codex and Copilot already name. Each comes in with its URL or command; a
          secret is never copied, and one that needs signing in asks for it.
        </p>
        {importable.isPending && <Skeleton className="h-16" />}
        {importable.isError && <Banner tone="danger">Their configuration couldn't be read: {message(importable.error)}</Banner>}
        {importable.isSuccess && found.length === 0 && (
          <EmptyState title="None of your agents names an MCP server">Add one with its URL or command instead.</EmptyState>
        )}
        {found.length > 0 && (
          <div className={cx(BOX, 'max-h-[50vh] overflow-y-auto')}>
            {found.map((each) => (
              <ImportableRow key={`${each.agent}:${each.server.name}`} found={each} onUse={onUse} />
            ))}
          </div>
        )}
        <span className="flex justify-end">
          <Button onClick={onClose}>Close</Button>
        </span>
      </div>
    </Dialog>
  )
}

function ServerRow({ view }: { view: McpServerView }) {
  const now = useNow()
  const save = useSave()
  const server = view.server
  // Only what's known already: listing a server's tools starts it.
  const tools = useQuery({ queryKey: keys.mcpTools(server.name), queryFn: () => api.mcpServerTools(server.name), enabled: false })
  const toolCount = view.tools ?? tools.data?.length
  const { tone, said, action } = status(view)
  const remote = Boolean(server.url)
  const ticked = Object.values(server.pages).filter(Boolean).length
  const extra = details(view, now)
  return (
    <div
      role="group"
      aria-label={server.name}
      className="flex flex-col gap-1.5 border-b border-line-subtle px-4 py-3 last:border-b-0"
    >
      <span className="flex flex-wrap items-center gap-2">
        <Dot tone={tone} label={said} />
        <Link
          to="/settings/plugins/mcp"
          search={{ name: server.name }}
          className="min-w-0 truncate font-medium text-accent-fg underline underline-offset-2 max-md:leading-11"
        >
          {server.name}
        </Link>
        <Tag tone={remote ? 'info' : 'neutral'}>{remote ? 'Remote' : 'Local'}</Tag>
        {!remote && !server.sandboxed && <Tag tone="warn">runs as you</Tag>}
        {server.off_by_default && <Tag tone="info">Off by default</Tag>}
        <span className={cx(SUB, 'max-md:order-last max-md:basis-full')}>{said}</span>
        <span className="ml-auto flex items-center gap-2">
          {action && (
            <Button size="sm" variant="primary" className="max-md:hidden" onClick={() => signIn(server.name)}>
              {action}
            </Button>
          )}
          {toolCount !== undefined && <span className="font-mono text-2xs text-fg-2">{count(toolCount)}</span>}
          <Link
            to="/settings/plugins/mcp"
            search={{ name: server.name }}
            aria-label={`Settings for ${server.name}`}
            className={buttonClass('secondary', 'sm')}
          >
            <Icon name="settings" className="h-4 w-4" />
            Settings
          </Link>
        </span>
      </span>
      <span className="truncate font-mono text-2xs text-fg-2">
        {targetOf(server)}
        {extra.length > 0 && <span className="max-md:hidden"> · {extra.join(' · ')}</span>}
      </span>
      <span className="flex flex-wrap items-center gap-2 text-sm text-fg-2">
        <span className="max-md:hidden">Available in</span>
        <WorkspaceChips
          label={server.name}
          on={server.workspaces}
          onChange={(workspaces) => void save({ ...server, workspaces })}
        />
        <span className="ml-3 inline-flex items-center gap-1.5 max-md:hidden">
          Pages <Tag tone={ticked ? 'accent' : 'neutral'}>{ticked ? count(ticked) : 'off'}</Tag>
        </span>
      </span>
      {action && (
        <Button variant="primary" size="touch" className="md:hidden" onClick={() => signIn(server.name)}>
          {action}
        </Button>
      )}
    </div>
  )
}

function RuleSelect({ tool, rule, onChange }: { tool: ConnectorTool; rule: Rule | undefined; onChange: (rule?: Rule) => void }) {
  const fallback: Rule = tool.read_only ? 'allow' : 'ask'
  return (
    <Select
      aria-label={`${tool.name}: when an agent calls it`}
      className="text-xs"
      value={rule ?? fallback}
      onChange={(event) => {
        const next = event.target.value as Rule
        onChange(next === fallback ? undefined : next)
      }}
    >
      {RULES.map((choice) => (
        <option key={choice.value} value={choice.value}>
          {choice.label}
        </option>
      ))}
    </Select>
  )
}

function withRule(rules: McpServer['rules'], tool: string, rule?: Rule): McpServer['rules'] {
  const { [tool]: _was, ...rest } = rules
  return rule ? { ...rest, [tool]: rule } : rest
}

function ToolRow({
  tool,
  rule,
  onRule,
  pages,
}: {
  tool: ConnectorTool
  rule: Rule | undefined
  onRule: (rule?: Rule) => void
  pages?: { on: boolean; onChange: (on: boolean) => void }
}) {
  return (
    <div
      className={cx(
        'grid items-center gap-3 border-b border-line-subtle px-4 py-[7px] last:border-b-0',
        pages
          ? 'grid-cols-[minmax(0,1fr)_auto_110px_44px] md:grid-cols-[minmax(0,1fr)_60px_110px_52px]'
          : 'grid-cols-[minmax(0,1fr)_auto_110px] md:grid-cols-[minmax(0,1fr)_60px_110px]',
      )}
    >
      <span className="min-w-0">
        <span className="block truncate font-mono text-xs text-fg-1">{tool.name}</span>
        {tool.description && <span className="block truncate text-xs text-fg-2">{tool.description}</span>}
      </span>
      <Tag tone={tool.read_only ? 'ok' : 'warn'} className="justify-self-start">
        {tool.read_only ? 'reads' : 'acts'}
      </Tag>
      <RuleSelect tool={tool} rule={rule} onChange={onRule} />
      {pages && (
        <label className="flex justify-self-end max-md:size-11 max-md:items-center max-md:justify-center">
          <input
            type="checkbox"
            aria-label={`${tool.name} for pages`}
            className="accent-[var(--accent)] max-md:h-5 max-md:w-5"
            checked={pages.on}
            onChange={(event) => pages.onChange(event.target.checked)}
          />
        </label>
      )}
    </div>
  )
}

/** The ticks pages get when they're let use a server: the tools it marks as only reading. */
function readsFor(tools: ConnectorTool[]): Record<string, boolean> {
  return Object.fromEntries(tools.filter((tool) => tool.read_only).map((tool) => [tool.name, true]))
}

type Step = 'server' | 'sign-in' | 'tools'

const STEPS: { id: Step; label: string }[] = [
  { id: 'server', label: '1 Server' },
  { id: 'sign-in', label: '2 Sign in' },
  { id: 'tools', label: '3 Tools' },
]

function Steps({ step }: { step: Step }) {
  return (
    <span className="flex items-center gap-1.5 text-xs text-fg-3 max-md:hidden" aria-label="steps">
      {STEPS.map((each, index) => (
        <span key={each.id} className="flex items-center gap-1.5">
          {index > 0 && <span aria-hidden="true">›</span>}
          <span className={cx(each.id === step && 'font-medium text-fg-1')} aria-current={each.id === step ? 'step' : undefined}>
            {each.label}
          </span>
        </span>
      ))}
    </span>
  )
}

function Field({ label, note, children }: { label: string; note?: ReactNode; children: ReactNode }) {
  return (
    <label className="flex flex-col gap-1 text-sm">
      <span>
        {label} {note && <span className={SUB}>— {note}</span>}
      </span>
      {children}
    </label>
  )
}

/** A step's button onward, with Enter's hint while it can be pressed. */
function Primary({
  children,
  busy,
  disabled = false,
  submit = false,
  icon,
  onClick,
}: {
  children: ReactNode
  busy: boolean
  disabled?: boolean
  submit?: boolean
  icon?: IconName
  onClick?: () => void
}) {
  return (
    <Button variant="primary" type={submit ? 'submit' : 'button'} icon={icon} disabled={busy || disabled} onClick={onClick}>
      {children}
      {!disabled && !busy && <Kbd onAccent>⏎</Kbd>}
    </Button>
  )
}

function Panel({ children }: { children: ReactNode }) {
  return <div className="flex flex-col gap-1.5 rounded-md border border-line bg-bg px-3 py-2.5 text-sm">{children}</div>
}

/** A choice of where a local server runs, drawn as a card. */
function WhereCard({
  checked,
  disabled,
  title,
  children,
  onPick,
}: {
  checked: boolean
  disabled?: boolean
  title: string
  children: ReactNode
  onPick: () => void
}) {
  return (
    <label
      className={cx(
        'flex items-start gap-2.5 rounded-md border px-3 py-2.5',
        checked ? 'border-accent bg-accent-tint' : 'border-line bg-bg',
        disabled ? 'cursor-not-allowed opacity-50' : 'cursor-pointer',
      )}
    >
      <input
        type="radio"
        name="where"
        className="mt-1 accent-[var(--accent)]"
        checked={checked}
        disabled={disabled}
        onChange={onPick}
      />
      <span className="flex min-w-0 flex-col gap-1">
        <span className="text-sm font-medium">{title}</span>
        <span className={SUB}>{children}</span>
      </span>
    </label>
  )
}

/**
 * Add a server (ADR 0224): its URL or command, what it needs, then its tools and workspaces. Checking a server keeps it,
 * on in no workspace, so Silt can sign in and list its tools; Cancel takes that back.
 */
function AddServer({ seed, onClose }: { seed: Seed; onClose: () => void }) {
  const queries = useQueryClient()
  const workspaces = useWorkspaces()
  const looking = useWorkspace()
  const sandboxWhy = noSandbox(workspaces.data)
  const editing = seed.previous !== undefined
  const [target, setTarget] = useState(seed.target)
  const [name, setName] = useState(seed.name || guessName(seed.target))
  const [named, setNamed] = useState(Boolean(seed.name))
  const [where, setWhere] = useState<'sandbox' | 'you'>(editing && !seed.server?.sandboxed ? 'you' : 'sandbox')
  const [vars, setVars] = useState(seed.server?.pass_env.join(', ') ?? '')
  const [hosts, setHosts] = useState(seed.server?.hosts.join(', ') ?? '')
  const [step, setStep] = useState<Step>('server')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string>()
  const [probe, setProbe] = useState<Probe>()
  // What's kept while adding, under its name then.
  const [kept, setKept] = useState<McpServer>()
  const [useToken, setUseToken] = useState(false)
  const [token, setToken] = useState({ header: 'Authorization', value: '' })
  const [clientId, setClientId] = useState(seed.server?.oauth?.client_id ?? '')
  const [refused, setRefused] = useState<string>()
  const [waiting, setWaiting] = useState<string>()
  const [signedIn, setSignedIn] = useState<string | null>()
  const [rules, setRules] = useState(seed.server?.rules ?? {})
  const [chosen, setChosen] = useState<string[]>()
  const [offByDefault, setOffByDefault] = useState(seed.server?.off_by_default ?? false)
  const [pagesOn, setPagesOn] = useState(Object.values(seed.server?.pages ?? {}).some(Boolean))
  const servers = useQuery({ queryKey: keys.mcpServers, queryFn: api.mcpServers })
  // Which wait for a sign-in is current; going back, closing or signing in again ends the one before.
  const attempt = useRef(0)
  useEffect(
    () => () => {
      attempt.current += 1
    },
    [],
  )
  const tools = useQuery({
    queryKey: keys.mcpTools(kept?.name ?? ''),
    queryFn: () => api.mcpServerTools(kept!.name),
    enabled: step === 'tools' && kept !== undefined,
  })
  const remote = isRemote(target)
  const whereShown = sandboxWhy ? 'you' : where
  const shownWorkspaces =
    chosen ?? (looking.kind === 'workspace' ? [looking.id] : workspaces.data ? [workspaces.data.default] : [])
  const oauth = probe?.needs.needs === 'o_auth' ? probe.needs : undefined
  const issuer = oauth ? hostOf(oauth.issuer) : hostOf(target)
  const tokenStep = useToken || probe?.needs.needs === 'token'

  /** Signing in finishes in the browser: asks the list until it says how it went. */
  const waitForSignIn = async (server: string) => {
    const mine = ++attempt.current
    while (attempt.current === mine) {
      await new Promise((resolve) => setTimeout(resolve, SIGN_IN_POLL_MS))
      const views = await api.mcpServers().catch(() => [])
      if (attempt.current !== mine) return
      const state = views.find((view) => view.server.name === server)?.sign_in
      if (state?.state === 'signed_in') {
        setWaiting(undefined)
        setSignedIn(state.account)
        setStep('tools')
        return
      }
      if (state?.state === 'expired') {
        setWaiting(undefined)
        setRefused(state.why)
        return
      }
    }
  }

  const draft = (): McpServer => {
    const base = seed.server ?? EMPTY
    const [command, ...args] = words(target.trim())
    const sandboxed = !remote && whereShown === 'sandbox'
    return {
      ...base,
      name: name.trim(),
      url: remote ? target.trim() : null,
      command: remote ? null : (command ?? null),
      args: remote ? [] : args,
      header_env: remote ? base.header_env : {},
      header_secret: remote ? (kept?.header_secret ?? base.header_secret) : [],
      oauth: remote ? (kept?.oauth ?? base.oauth) : null,
      pass_env: remote ? [] : list(vars),
      sandboxed,
      hosts: sandboxed ? list(hosts) : [],
      workspaces: editing ? base.workspaces : [],
    }
  }

  /** Keeps `server` in place of what was kept so far, or of the server being changed. */
  const keep = async (server: McpServer) => {
    await api.putMcpServer(server, kept?.name ?? seed.previous ?? server.name)
    setKept(server)
    void queries.invalidateQueries({ queryKey: keys.mcpServers })
    return server
  }

  const run = (work: () => Promise<void>, failed: (said: string) => void = setError) => {
    setBusy(true)
    setError(undefined)
    work()
      .catch((failure: unknown) => failed(message(failure)))
      .finally(() => setBusy(false))
  }

  const nameProblem = (): string | undefined => {
    const wanted = name.trim()
    if (!agentNameOk(wanted)) return `A name is 1 to 64 letters, digits, - and _, and not ${RESERVED.join(' or ')}.`
    const ours = [kept?.name, seed.previous]
    if (servers.data?.some((view) => view.server.name === wanted && !ours.includes(wanted)))
      return `A server named ${wanted} is set up already.`
  }

  const check = (event?: FormEvent) => {
    event?.preventDefault()
    const problem = nameProblem()
    if (!target.trim()) return setError('Paste its URL, or the command that starts it.')
    if (problem) return setError(problem)
    run(
      async () => {
        if (!remote) {
          await keep(draft())
          setStep('tools')
          return
        }
        setProbe(undefined)
        const found = await api.probeMcpServer(target.trim())
        if (found.error) return setError(found.error)
        setProbe(found)
        const offered = asName(found.name)
        const finalName = !named && agentNameOk(offered) ? offered : name.trim()
        if (finalName !== name.trim()) setName(finalName)
        if (found.needs.needs === 'nothing') {
          await keep({ ...draft(), name: finalName })
          setStep('tools')
        } else {
          setUseToken(found.needs.needs === 'token')
          setStep('sign-in')
        }
      },
      (said) => setError(`Couldn't check it: ${said}`),
    )
  }

  const startSignIn = () => {
    setRefused(undefined)
    run(
      async () => {
        const server = await keep({ ...draft(), header_secret: [], oauth: { client_id: clientId.trim() || null } })
        const url = await api.mcpSignIn(server.name)
        setWaiting(url)
        window.open(url, '_blank', 'noopener')
        void waitForSignIn(server.name)
      },
      (said) => setRefused(said),
    )
  }

  const keepToken = (event?: FormEvent) => {
    event?.preventDefault()
    const header = token.header.trim()
    if (!header || !token.value) return setError('Give the header and its value.')
    run(async () => {
      const server = await keep({ ...draft(), oauth: null })
      await api.setMcpServerSecret(server.name, header, token.value)
      setKept({
        ...server,
        header_secret: [...server.header_secret.filter((each) => each.toLowerCase() !== header.toLowerCase()), header],
      })
      setStep('tools')
    })
  }

  const finish = (event?: FormEvent) => {
    event?.preventDefault()
    if (!kept) return
    const pages = pagesOn ? (Object.values(kept.pages).some(Boolean) ? kept.pages : readsFor(tools.data ?? [])) : {}
    run(async () => {
      await api.putMcpServer({ ...kept, workspaces: shownWorkspaces, off_by_default: offByDefault, rules, pages }, kept.name)
      void queries.invalidateQueries({ queryKey: keys.mcpServers })
      toast(editing ? `Saved ${kept.name}` : `Added ${kept.name}`, 'ok')
      onClose()
    })
  }

  const cancel = () => {
    if (kept) {
      const undo = seed.server && editing ? api.putMcpServer(seed.server, kept.name) : api.removeMcpServer(kept.name)
      void undo.then(
        () => queries.invalidateQueries({ queryKey: keys.mcpServers }),
        (failure: unknown) => toast(message(failure), 'danger'),
      )
    }
    onClose()
  }

  const backToServer = () => {
    attempt.current += 1
    setWaiting(undefined)
    setRefused(undefined)
    setError(undefined)
    setStep('server')
  }

  const remoteLine = (
    <span className="flex min-w-0 items-center gap-2">
      <Tag tone="info">Remote</Tag>
      <code className="min-w-0 truncate font-mono text-xs">{target.trim()}</code>
      {!waiting && (
        <Button size="sm" variant="ghost" className="ml-auto" onClick={backToServer}>
          Change
        </Button>
      )}
    </span>
  )

  const footer = (children: ReactNode) => (
    <div className="-mx-5 mt-4 -mb-4 flex flex-wrap items-center justify-end gap-1.5 border-t border-line px-5 py-3">
      {children}
    </div>
  )

  return (
    <Dialog open onClose={cancel} title={editing ? `Change ${seed.previous}` : 'Add an MCP server'} aside={<Steps step={step} />}>
      {step === 'server' && (
        <form className="flex flex-col gap-3" onSubmit={check}>
          <Field label="Its URL, or the command that starts it">
            <Input
              autoFocus
              aria-label="URL or command"
              className="font-mono text-xs"
              placeholder="https://mcp.example.com/mcp"
              value={target}
              onChange={(event) => {
                setTarget(event.target.value)
                setProbe(undefined)
                if (!named) setName(guessName(event.target.value))
              }}
            />
          </Field>
          <Field
            label="Name"
            note={
              <>
                what agents see its tools under, as <code className="font-mono">mcp__{name.trim() || 'name'}__…</code>
              </>
            }
          >
            <Input
              aria-label="name"
              className="font-mono text-xs"
              value={name}
              onChange={(event) => {
                setName(event.target.value)
                setNamed(true)
              }}
            />
          </Field>
          {(remote || !target.trim()) && !busy && (
            <p className={SUB}>
              A URL is a remote server, reached through Silt with your sign-in. A command is a local server, run by Silt in a
              sandbox of its own.
            </p>
          )}
          {remote && busy && (
            <Panel>
              <span className={cx(SUB, 'flex items-center gap-2')}>
                <Spinner />
                Asking <code className="font-mono">{hostOf(target)}</code> what it needs…
              </span>
            </Panel>
          )}
          {!remote && target.trim() && (
            <>
              <fieldset className="flex flex-col gap-2">
                <legend className="mb-1.5 text-sm">Where it runs</legend>
                <WhereCard
                  title="In its own sandbox"
                  checked={whereShown === 'sandbox'}
                  disabled={Boolean(sandboxWhy)}
                  onPick={() => setWhere('sandbox')}
                >
                  {sandboxWhy ?? 'Its own folder, and a network only to the hosts you name. It can’t reach apps on this machine.'}
                </WhereCard>
                <WhereCard title="As you, outside the sandbox" checked={whereShown === 'you'} onPick={() => setWhere('you')}>
                  For servers that drive an app on this machine, such as Blender or Unreal Engine on{' '}
                  <code className="font-mono">localhost</code>.
                </WhereCard>
              </fieldset>
              {whereShown === 'you' && (
                <Banner tone="warn">
                  It can read your files and reach anything you can. Silt still asks before each of its tools is called, until you
                  allow it.
                </Banner>
              )}
              {whereShown === 'sandbox' && (
                <Field label="Hosts it reaches" note="through Silt only; none else">
                  <Input
                    aria-label="hosts it reaches"
                    className="font-mono text-xs"
                    placeholder="api.example.com"
                    value={hosts}
                    onChange={(event) => setHosts(event.target.value)}
                  />
                </Field>
              )}
              <Field label="Variables it gets" note="by name, from Silt’s environment; none else">
                <Input
                  aria-label="variables it gets"
                  className="font-mono text-xs"
                  placeholder="API_KEY"
                  value={vars}
                  onChange={(event) => setVars(event.target.value)}
                />
              </Field>
            </>
          )}
          {error && <Banner tone="danger">{error}</Banner>}
          {footer(
            <>
              <Button onClick={cancel}>Cancel</Button>
              <Primary submit busy={busy}>
                {busy
                  ? remote
                    ? 'Checking…'
                    : 'Starting…'
                  : remote || !target.trim()
                    ? 'Check it'
                    : 'Start it and list its tools'}
              </Primary>
            </>,
          )}
        </form>
      )}
      {step === 'sign-in' && !tokenStep && (
        <div className="flex flex-col gap-3">
          {remoteLine}
          {waiting ? (
            <Panel>
              <span className="flex items-center gap-2">
                <Spinner />
                <b className="font-medium">Finish signing in in your browser</b>
              </span>
              <span className={SUB}>{issuer}’s page opened in a new tab. This waits until you approve or close it.</span>
              <span className="flex flex-wrap items-center gap-1.5">
                <a href={waiting} target="_blank" rel="noopener noreferrer" className={buttonClass('secondary', 'sm')}>
                  <Icon name="external" />
                  Open the page again
                </a>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() =>
                    void navigator.clipboard?.writeText(waiting).then(
                      () => toast('Link copied', 'ok'),
                      () => toast("The link couldn't be copied", 'danger'),
                    )
                  }
                >
                  Copy its link
                </Button>
              </span>
            </Panel>
          ) : refused ? (
            <>
              <Banner tone="danger" urgent>
                Couldn’t sign in to <code className="font-mono">{issuer}</code>: {refused}
              </Banner>
              <Field label="Client ID" note="one the service gave you, if it takes no other">
                <Input
                  autoFocus
                  aria-label="client ID"
                  className="font-mono text-xs"
                  value={clientId}
                  onChange={(event) => setClientId(event.target.value)}
                />
              </Field>
            </>
          ) : (
            <Panel>
              <span className="flex items-center gap-2">
                <Icon name="lock" className="text-fg-2" />
                <b className="font-medium">{name.trim()} needs you to sign in</b>
              </span>
              <dl className="grid grid-cols-[max-content_minmax(0,1fr)] gap-x-3 gap-y-1">
                <dt className="text-fg-2">Signs in at</dt>
                <dd className="font-mono text-xs [overflow-wrap:anywhere]">{issuer}</dd>
                <dt className="text-fg-2">Silt asks for</dt>
                <dd className="font-mono text-xs [overflow-wrap:anywhere]">
                  {oauth?.scopes.join(', ') || 'what the server asks'}
                </dd>
                <dt className="text-fg-2">As the client</dt>
                <dd className="font-mono text-xs [overflow-wrap:anywhere]">{clientId.trim() || `Silt (${CLIENT_DOCUMENT})`}</dd>
              </dl>
              <span className={SUB}>
                Your browser opens {issuer}’s page. The token comes back to this machine’s keyring; no agent ever holds it.
              </span>
            </Panel>
          )}
          {error && <Banner tone="danger">{error}</Banner>}
          {footer(
            <>
              {!waiting && (
                <Button variant="ghost" className="mr-auto" onClick={() => setUseToken(true)}>
                  Use a token instead
                </Button>
              )}
              <Button onClick={cancel}>Cancel</Button>
              {waiting ? (
                <Primary busy disabled>{`Waiting for ${issuer}…`}</Primary>
              ) : (
                <Primary busy={busy} icon="external" disabled={Boolean(refused) && !clientId.trim()} onClick={startSignIn}>
                  Sign in with {issuer}
                </Primary>
              )}
            </>,
          )}
        </div>
      )}
      {step === 'sign-in' && tokenStep && (
        <form className="flex flex-col gap-3" onSubmit={keepToken}>
          {remoteLine}
          <Panel>
            <span className="flex items-center gap-2">
              <Icon name="lock" className="text-fg-2" />
              <b className="font-medium">{name.trim()} takes a token</b>
            </span>
            <span className={SUB}>
              Silt sends it as a header with each request, from this machine’s keyring; no agent ever holds it.
            </span>
          </Panel>
          <div className="grid grid-cols-1 gap-3 md:grid-cols-[160px_minmax(0,1fr)]">
            <Field label="Header">
              <Input
                aria-label="header"
                className="font-mono text-xs"
                value={token.header}
                onChange={(event) => setToken({ ...token, header: event.target.value })}
              />
            </Field>
            <Field label="Its value">
              <Input
                autoFocus
                aria-label="its value"
                type="password"
                autoComplete="off"
                placeholder="Bearer …"
                value={token.value}
                onChange={(event) => setToken({ ...token, value: event.target.value })}
              />
            </Field>
          </div>
          {error && <Banner tone="danger">{error}</Banner>}
          {footer(
            <>
              {oauth && (
                <Button variant="ghost" className="mr-auto" onClick={() => setUseToken(false)}>
                  Sign in instead
                </Button>
              )}
              <Button onClick={cancel}>Cancel</Button>
              <Primary submit busy={busy}>
                {busy ? 'Keeping it…' : 'Keep it and list its tools'}
              </Primary>
            </>,
          )}
        </form>
      )}
      {step === 'tools' && kept && (
        <form className="flex flex-col gap-3" onSubmit={finish}>
          {signedIn !== undefined && (
            <Banner tone="ok" icon="check">
              Signed in to <b className="font-medium">{kept.name}</b>
              {signedIn ? ` as ${signedIn}` : ''}.
            </Banner>
          )}
          <span className="flex flex-wrap items-center gap-2">
            <span className="font-mono text-2xs tracking-[0.06em] text-fg-2 uppercase">
              {tools.data ? count(tools.data.length) : 'Tools'}
            </span>
            <span className={cx(SUB, 'ml-auto')}>Reads are allowed; anything else is asked until you allow it.</span>
          </span>
          {tools.isPending && (
            <Panel>
              <span className={cx(SUB, 'flex items-center gap-2')}>
                <Spinner />
                Starting {kept.name} and listing its tools…
              </span>
            </Panel>
          )}
          {tools.isError && <Banner tone="danger">Its tools couldn't be listed: {message(tools.error)}</Banner>}
          {tools.data && tools.data.length > 0 && (
            <div className={cx(BOX, 'max-h-[236px] overflow-y-auto')} aria-label="its tools">
              {tools.data.map((tool) => (
                <ToolRow
                  key={tool.name}
                  tool={tool}
                  rule={rules[tool.name]}
                  onRule={(rule) => setRules(withRule(rules, tool.name, rule))}
                />
              ))}
            </div>
          )}
          <div className="flex flex-col gap-1 text-sm">
            <span>On in</span>
            <WorkspaceChips label={kept.name} on={shownWorkspaces} onChange={setChosen} />
          </div>
          <span className="flex items-center gap-1 text-sm">
            <Switch on={offByDefault} label="Off by default" onChange={setOffByDefault} />
            Off by default <span className={SUB}>Enable in individual threads from the MCP menu.</span>
          </span>
          <span className="flex items-center gap-1 text-sm">
            <Switch on={pagesOn} label="Pages may use it" onChange={setPagesOn} />
            Artifact pages may use it <span className={SUB}>— you tick their tools on its page</span>
          </span>
          {error && <Banner tone="danger">{error}</Banner>}
          {footer(
            <>
              <Button onClick={backToServer}>Back</Button>
              <Primary submit busy={busy}>
                {editing ? `Save ${kept.name}` : `Add ${kept.name}`}
              </Primary>
            </>,
          )}
        </form>
      )}
    </Dialog>
  )
}

function Section({ label, children, aside }: { label: string; children: ReactNode; aside?: ReactNode }) {
  return (
    <section aria-label={label} className="flex flex-col gap-2">
      <span className="flex flex-wrap items-center gap-2">
        <h3 className="text-sm font-medium">{label}</h3>
        {aside}
      </span>
      <div className={BOX}>{children}</div>
    </section>
  )
}

/** One MCP server's page (ADR 0224): how Silt reaches it, where it's on, and each tool's rule. */
export function McpServerPage() {
  const { name } = useSearch({ strict: false }) as { name: string }
  const servers = useQuery({ queryKey: keys.mcpServers, queryFn: api.mcpServers })
  const view = servers.data?.find((candidate) => candidate.server.name === name)
  const remote = Boolean(view?.server.url)
  return (
    <Page
      title={
        <span className="flex min-w-0 items-center gap-2">
          <Link to="/settings/$section" params={{ section: 'plugins' }} className="text-fg-2 hover:text-fg-1">
            Plugins
          </Link>
          <Icon name="chevronRight" className="shrink-0 text-fg-3" />
          <Link to="/settings/$section" params={{ section: 'plugins' }} className="text-fg-2 hover:text-fg-1 max-md:hidden">
            MCP servers
          </Link>
          <Icon name="chevronRight" className="shrink-0 text-fg-3 max-md:hidden" />
          <span className="truncate font-mono">{name}</span>
          {view && <Tag tone={remote ? 'info' : 'neutral'}>{remote ? 'Remote MCP' : 'Local MCP'}</Tag>}
        </span>
      }
      actions={<span className="font-mono text-2xs text-fg-2">this machine only</span>}
      label="mcp-server"
    >
      {servers.isPending && <Skeleton className="h-40" />}
      {servers.isError && <Banner tone="danger">MCP servers couldn't be read: {message(servers.error)}</Banner>}
      {servers.isSuccess && !view && <EmptyState title={`No MCP server ${name} here`} />}
      {view && <ServerDetail view={view} />}
    </Page>
  )
}

function ServerDetail({ view }: { view: McpServerView }) {
  const queries = useQueryClient()
  const navigate = useNavigate()
  const now = useNow()
  const save = useSave()
  const [changing, setChanging] = useState(false)
  const server = view.server
  const tools = useQuery({ queryKey: keys.mcpTools(server.name), queryFn: () => api.mcpServerTools(server.name) })
  // Listing them is what dates the list and counts it in Settings' rows.
  useEffect(() => {
    if (tools.dataUpdatedAt) void queries.invalidateQueries({ queryKey: keys.mcpServers })
  }, [tools.dataUpdatedAt, queries])
  const ticked = Object.values(server.pages).some(Boolean)
  const signOut = () =>
    api.mcpSignOut(server.name).then(
      () => void queries.invalidateQueries({ queryKey: keys.mcpServers }),
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  const forget = (header: string) =>
    api.setMcpServerSecret(server.name, header, null).then(
      () => void queries.invalidateQueries({ queryKey: keys.mcpServers }),
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  const remove = () =>
    api.removeMcpServer(server.name).then(
      () => {
        void queries.invalidateQueries({ queryKey: keys.mcpServers })
        toast(`Removed ${server.name}`, 'ok')
        void navigate({ to: '/settings/$section', params: { section: 'plugins' } })
      },
      (failure: unknown) => toast(message(failure), 'danger'),
    )
  const state = view.sign_in
  return (
    <div className="flex max-w-[860px] flex-col gap-5">
      {state.state === 'expired' && (
        <Banner tone="warn" urgent>
          <span className="flex flex-wrap items-center gap-2">
            <span className="min-w-0 flex-1">
              {state.why} Agents’ calls to <code className="font-mono">{server.name}</code> fail until you sign in again.
            </span>
            <Button size="sm" variant="primary" icon="external" className="ml-auto" onClick={() => signIn(server.name)}>
              Sign in again
            </Button>
          </span>
        </Banner>
      )}
      {view.unavailable && (
        <Banner tone="danger" urgent>
          {view.unavailable}
        </Banner>
      )}
      <Section label="Connection">
        <div className={cx(ROW, 'items-center')}>
          <span className={SUB}>Server</span>
          <span className="flex min-w-0 items-center gap-2">
            <code className="min-w-0 truncate font-mono text-xs">{targetOf(server)}</code>
            <Button size="sm" variant="ghost" className="ml-auto" onClick={() => setChanging(true)}>
              Change
            </Button>
          </span>
        </div>
        {server.url ? (
          <div className={cx(ROW, 'items-center')}>
            <span className={SUB}>Sign-in</span>
            <SignInLine view={view} now={now} onSignOut={() => void signOut()} onForget={(header) => void forget(header)} />
          </div>
        ) : (
          <div className={ROW}>
            <span className={SUB}>Runs</span>
            <span className="flex flex-col gap-1 text-sm">
              {server.sandboxed ? (
                <span>
                  In its own sandbox
                  {server.hosts.length > 0 && (
                    <span className="text-fg-2">
                      , reaching <span className="font-mono text-xs">{server.hosts.join(', ')}</span>
                    </span>
                  )}
                </span>
              ) : (
                <span className="flex flex-wrap items-center gap-2">
                  As you, outside the sandbox <Tag tone="warn">runs as you</Tag>
                </span>
              )}
              {server.pass_env.length > 0 && (
                <span className={SUB}>
                  Gets <span className="font-mono">{server.pass_env.join(', ')}</span>
                </span>
              )}
            </span>
          </div>
        )}
        <div className={ROW}>
          <span className={SUB}>Agents see it as</span>
          <span className="text-sm">
            <code className="font-mono text-xs">mcp__{server.name}__…</code>{' '}
            <span className={SUB}>· through Silt, in and out of its sandbox</span>
          </span>
        </div>
      </Section>
      <Section label="Where it’s on">
        <div className={cx(ROW, 'items-center')}>
          <span className={SUB}>Agents in</span>
          <WorkspaceChips
            label={server.name}
            on={server.workspaces}
            onChange={(workspaces) => void save({ ...server, workspaces })}
          />
        </div>
        <div className={cx(ROW, 'items-center')}>
          <span className={SUB}>Off by default</span>
          <Switch
            label="Off by default"
            on={!!server.off_by_default}
            onChange={(off_by_default) => void save({ ...server, off_by_default })}
          />
          <span className={SUB}>Enable in individual threads from the MCP menu.</span>
        </div>
        <div className={cx(ROW, 'items-center')}>
          <span className={SUB}>Artifact pages</span>
          <span className="flex items-center gap-1">
            <Switch
              on={ticked}
              label="Pages may use it"
              onChange={(on) => void save({ ...server, pages: on ? readsFor(tools.data ?? []) : {} })}
            />
            <span className={SUB}>only the tools ticked below, each action confirmed by the viewer</span>
          </span>
        </div>
      </Section>
      <Section
        label="Tools"
        aside={
          <>
            {tools.data && (
              <span className={SUB}>
                {tools.data.length}
                {view.listed_ms !== null && ` · listed ${agoWithSuffix(view.listed_ms, now)}`}
              </span>
            )}
            <span className={cx(SUB, 'ml-auto max-md:hidden')}>When an agent calls it</span>
            <span className={cx(SUB, 'w-[52px] text-right max-md:hidden')}>Pages</span>
          </>
        }
      >
        {tools.isPending && (
          <p className={cx(SUB, 'flex items-center gap-2 px-4 py-3')}>
            <Spinner />
            Starting {server.name} and listing its tools…
          </p>
        )}
        {tools.isError && <p className="px-4 py-3 text-sm text-danger">Its tools couldn't be listed: {message(tools.error)}</p>}
        {tools.data?.length === 0 && <p className="px-4 py-3 text-sm text-fg-2">It offers no tools.</p>}
        {tools.data?.map((tool) => (
          <ToolRow
            key={tool.name}
            tool={tool}
            rule={server.rules[tool.name]}
            onRule={(rule) => void save({ ...server, rules: withRule(server.rules, tool.name, rule) })}
            pages={{
              on: server.pages[tool.name] === true,
              onChange: (on) => void save({ ...server, pages: { ...server.pages, [tool.name]: on } }),
            }}
          />
        ))}
      </Section>
      <div>
        <Button variant="danger" onClick={() => void remove()}>
          Remove {server.name}
        </Button>
      </div>
      {changing && (
        <AddServer
          seed={{ name: server.name, target: targetOf(server), server, previous: server.name }}
          onClose={() => setChanging(false)}
        />
      )}
    </div>
  )
}

function SignInLine({
  view,
  now,
  onSignOut,
  onForget,
}: {
  view: McpServerView
  now: number
  onSignOut: () => void
  onForget: (header: string) => void
}) {
  const state = view.sign_in
  const line = (tone: DotTone, said: ReactNode, action: ReactNode) => (
    <span className="flex min-w-0 flex-wrap items-center gap-2 text-sm">
      <Dot tone={tone} />
      <span className="min-w-0">{said}</span>
      <span className="ml-auto">{action}</span>
    </span>
  )
  const again = (label: string) => (
    <Button size="sm" variant={state.state === 'expired' ? 'secondary' : 'primary'} onClick={() => signIn(view.server.name)}>
      {label}
    </Button>
  )
  switch (state.state) {
    case 'signed_in':
      return line(
        'ok',
        `${state.account ?? 'Signed in'} · OAuth${state.refreshed_ms !== null ? `, refreshed ${agoWithSuffix(state.refreshed_ms, now)}` : ''}`,
        <Button size="sm" onClick={onSignOut}>
          Sign out
        </Button>,
      )
    case 'expired':
      return line('warn', 'Expired', again('Sign in again'))
    case 'needed':
      return line('warn', 'Not signed in on this machine', again('Sign in'))
    case 'not_needed':
      return view.server.header_secret.length ? (
        <span className="flex flex-col gap-1">
          {view.server.header_secret.map((header) => (
            <span key={header}>
              {line(
                'ok',
                <>
                  <code className="font-mono text-xs">{header}</code> in this machine’s keyring
                </>,
                <Button size="sm" variant="ghost" onClick={() => onForget(header)}>
                  Forget
                </Button>,
              )}
            </span>
          ))}
        </span>
      ) : (
        line('ok', 'None needed', null)
      )
  }
}

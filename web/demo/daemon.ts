// Stands in for the daemon in the demo: the same paths and shapes, answered in the page from `world.ts`. Nothing is
// sent anywhere, and no model runs. What the demo leaves out answers with an error that says so.

import type {
  AgentChoices,
  AgentStatus,
  AgentUsage,
  ApprovalView,
  ArtifactListed,
  BusEvent,
  CommentView,
  ComputerView,
  DaemonStatus,
  GraphRow,
  HandoffView,
  HistoryPage,
  LiveState,
  MrDetails,
  NetworkView,
  Resumed,
  Reverted,
  SearchResult,
  StartOptions,
  ThemeCatalog,
  ThemeSummary,
  ThreadLink,
  ThreadOpened,
  TurnInfo,
  UpdateView,
  VoiceStatus,
  WorkspacesView,
} from '../src/api.generated'
import { DEFAULT_APPEARANCE } from '../src/theme'
import { type Files, diffOf, statsOf } from './diff'
import { SETTINGS } from './settings'
import { type Step, afterApproval, afterEscalation, afterPermission, digestsGoOn, talkFor, turnFor } from './turns'
import { entry, prompted } from './script'
import { ofOneThread, overview } from './usage'
import { COMMITS, DIGESTS_THREAD, PUSH, REFUSED } from './silt'
import * as base from './thread'
import type { Thread } from './thread'
import * as world from './world'

const threads = world.threads()
let approvals: ApprovalView[] = [PUSH]
let merges = structuredClone(world.MRS)
const seenInMr = new Set<string>()
let appearance = DEFAULT_APPEARANCE
let made = 0
/** An id as Silt makes one: in order, and 32 hex digits long. */
const newId = () => `01a29d9${Date.now().toString(16).padStart(12, '0')}${String(++made).padStart(13, '0')}`

// ---- Events

const sockets = new Set<DemoSocket>()

function tell(event: BusEvent) {
  for (const socket of sockets) socket.hear(event)
}

/** The one socket the page opens, which hears what the demo's daemon says changed. */
class DemoSocket extends EventTarget {
  static readonly CONNECTING = 0
  static readonly OPEN = 1
  static readonly CLOSING = 2
  static readonly CLOSED = 3
  readyState = DemoSocket.CONNECTING
  onopen: (() => void) | null = null
  onmessage: ((message: { data: string }) => void) | null = null
  onclose: (() => void) | null = null
  private beat: ReturnType<typeof setInterval> | undefined

  constructor() {
    super()
    setTimeout(() => {
      this.readyState = DemoSocket.OPEN
      sockets.add(this)
      this.onopen?.()
      this.beat = setInterval(() => this.hear({ event: 'beat' }), 10_000)
    }, 0)
  }

  hear(event: BusEvent) {
    this.onmessage?.({ data: JSON.stringify(event) })
  }

  send() {}

  close() {
    clearInterval(this.beat)
    sockets.delete(this)
    this.readyState = DemoSocket.CLOSED
    this.onclose?.()
  }
}

// ---- Turns

/** The projects with code for a turn to change. */
const CODE = new Set([base.SILT, base.FERRY])

/** What stops the turn a thread's agent is in. */
const running = new Map<string, AbortController>()

const pause = (ms: number, signal: AbortSignal) =>
  new Promise<void>((resolve, reject) => {
    const timer = setTimeout(resolve, ms)
    signal.addEventListener('abort', () => (clearTimeout(timer), reject(signal.reason)), { once: true })
  })

function changeStatus(thread: Thread, change: Partial<AgentStatus>) {
  if (!thread.status) return
  thread.status = { ...thread.status, ...change }
  thread.summary = { ...thread.summary, agent_state: thread.status.state, last_ms: Date.now() }
  tell({ event: 'agent', thread: thread.summary.id, status: thread.status })
  tell({ event: 'threads' })
}

function record(thread: Thread, draft: ReturnType<typeof prompted>) {
  const { id } = thread.summary
  thread.history = [...thread.history, { ...draft, index: thread.history.length, thread: id, time_ms: Date.now() }]
  thread.summary = {
    ...thread.summary,
    last_ms: Date.now(),
    messages: thread.history.length,
    edits: thread.summary.edits + (draft.tool?.kind === 'edit' ? 1 : 0),
  }
  tell({ event: 'thread', thread: id, deltas: thread.history.length })
}

async function stream(thread: Thread, kind: 'message' | 'thought', text: string, signal: AbortSignal) {
  const after = thread.history.length
  let restart = true
  for (const piece of text.match(/\S+\s*/g) ?? []) {
    await pause(28, signal)
    const field = kind === 'message' ? 'streaming' : 'thinking'
    if (thread.status) {
      const said = (restart ? '' : thread.status[field]) + piece
      thread.status = { ...thread.status, [field]: said, said_after: after }
    }
    tell({ event: 'agent_text', thread: thread.summary.id, kind, text: piece, tool_use_id: null, restart, after })
    restart = false
  }
}

function write(thread: Thread, path: string, after: string) {
  const turn = turnsOf(thread).length
  const before = thread.files[path]?.after ?? null
  thread.files = { ...thread.files, [path]: { before: thread.files[path]?.before ?? null, after } }
  const already = thread.byTurn.get(turn) ?? {}
  thread.byTurn.set(turn, { ...already, [path]: { before: already[path] ? already[path].before : before, after } })
}

async function play(thread: Thread, steps: Step[]) {
  const { id } = thread.summary
  running.get(id)?.abort()
  const stopper = new AbortController()
  running.set(id, stopper)
  changeStatus(thread, { state: 'working', permissions: [], escalations: [], streaming: '', thinking: '' })
  try {
    for (const step of steps) {
      await pause(step.wait ?? 500, stopper.signal)
      if ('file' in step) write(thread, step.file, step.after)
      else if ('patch' in step) {
        thread.files = { ...thread.files, ...step.patch }
        const turn = turnsOf(thread).length
        thread.byTurn.set(turn, { ...thread.byTurn.get(turn), ...step.patch })
      } else if ('prints' in step) {
        tell({
          event: 'agent_text',
          thread: id,
          kind: 'tool',
          text: step.text,
          tool_use_id: step.prints,
          restart: true,
          after: null,
        })
      } else if ('approve' in step) {
        approvals = [...approvals, { ...step.approve, created_ms: Date.now() }]
        changeStatus(thread, { state: 'awaiting_permission' })
        tell({ event: 'approvals' })
        return
      } else if ('ask' in step) {
        changeStatus(thread, { state: 'awaiting_permission', permissions: [step.ask] })
        return
      } else {
        const { draft } = step
        if (draft.kind === 'assistant') await stream(thread, 'message', draft.text, stopper.signal)
        if (draft.kind === 'thinking') await stream(thread, 'thought', draft.text, stopper.signal)
        record(thread, draft)
        if (draft.kind === 'assistant' || draft.kind === 'thinking') changeStatus(thread, { streaming: '', thinking: '' })
      }
    }
    changeStatus(thread, { state: 'idle' })
  } catch {
    // The person stopped it, or sent something else.
  }
}

function prompt(thread: Thread, text: string) {
  thread.status ??= base.statusOf(agentIdOf(thread.summary.agent), 'idle', true)
  record(thread, prompted(text))
  const { agent } = thread.status
  // A chat has no project, and the notes no tests to run.
  const steps = CODE.has(thread.summary.repo) ? turnFor(text, thread.preset, agent, `d${++made}`) : talkFor(agent)
  void play(thread, steps)
}

function stop(thread: Thread, state: 'idle' | 'stopped') {
  running.get(thread.summary.id)?.abort()
  changeStatus(thread, { state, permissions: [], escalations: [], streaming: '', thinking: '' })
}

// ---- What each path answers

class Refused extends Error {
  readonly status: number
  constructor(status: number, said: string) {
    super(said)
    this.status = status
  }
}

const NOT_HERE = "This part of Silt isn't in the demo. Install Silt to use it."

function agentIdOf(command: string | null): string {
  const known: Record<string, string> = { claude: 'claude-acp', codex: 'codex-acp', agy: 'antigravity-acp', local: 'local' }
  return known[command ?? 'claude'] ?? command ?? 'claude-acp'
}

const commandOf = (id: string) => (id === 'antigravity-acp' ? 'agy' : id.replace(/-acp$|-cli$/, ''))

function threadAt(id: string): Thread {
  const found = threads.get(id) ?? [...threads.values()].find((thread) => thread.summary.id.endsWith(id))
  if (!found) throw new Refused(404, 'no such thread')
  return found
}

function turnsOf(thread: Thread): TurnInfo[] {
  return thread.history
    .filter((entry) => entry.kind === 'user' && !entry.side)
    .map((entry, at) => ({ number: at + 1, entry: entry.index, prompt: entry.text }))
}

const liveOf = (thread: Thread): LiveState => ({
  deltas: thread.history.length,
  agent: thread.status,
  preset: thread.preset,
  sandbox: thread.sandbox,
  computer: false,
})

function historyOf(thread: Thread, query: URLSearchParams): HistoryPage {
  const from = Number(query.get('offset') ?? 0)
  return {
    thread: thread.summary.id,
    total: thread.history.length,
    entries: thread.history.slice(from),
    from: Math.min(from, thread.history.length),
    version: thread.history.length,
    tasks: [],
  }
}

function filesOf(thread: Thread, query: URLSearchParams): Files {
  const turn = query.get('turn')
  return turn === null ? thread.files : (thread.byTurn.get(Number(turn)) ?? {})
}

const NO_HANDOFF: HandoffView = { only_on: [], run: null }

function opened(thread: Thread): ThreadOpened {
  return {
    live: liveOf(thread),
    turns: turnsOf(thread),
    comments: thread.comments,
    queue: thread.queue,
    behind: { files: 0, looking: false },
    design: null,
    approvals: approvals.filter((asked) => asked.thread === thread.summary.id),
  }
}

function start(body: Partial<StartOptions> & { agent: string; thread?: string; clone?: string }): string {
  const { agent } = body
  if (body.thread) {
    const thread = threadAt(body.thread)
    thread.status = base.statusOf(agent, 'idle', true)
    if (body.preset) thread.preset = body.preset
    thread.summary = { ...thread.summary, agent: commandOf(agent) }
    changeStatus(thread, {})
    if (body.prompt) prompt(thread, body.prompt)
    return thread.summary.id
  }
  const id = newId()
  const project = world.PROJECTS.find((known) => known.clone === body.clone)
  const said = body.prompt?.trim().split('\n')[0] ?? ''
  const summary = base.summaryOf({
    id,
    title: said ? (said.length > 60 ? `${said.slice(0, 59)}…` : said) : null,
    agent: commandOf(agent),
    created_ms: Date.now(),
    last_ms: Date.now(),
    ...(project
      ? { repo: project.repo, workspace: project.workspace, server: project.server, local_only: project.home === 'local' }
      : { repo: '', workspace: null, server: null }),
  })
  const thread: Thread = {
    summary,
    history: [],
    files: {},
    byTurn: new Map(),
    status: base.statusOf(agent, 'idle', true),
    preset: body.preset ?? 'ask_before_commands',
    sandbox: null,
    comments: [],
    queue: [],
  }
  threads.set(id, thread)
  changeStatus(thread, {})
  if (body.prompt) prompt(thread, body.prompt)
  return id
}

function fork(from: Thread, turn?: number): Resumed {
  const id = newId()
  const next = turn === undefined ? undefined : turnsOf(from)[turn]?.entry
  const history = from.history.slice(0, next ?? undefined).map((entry) => ({ ...entry, origin: 'inherited' }))
  threads.set(id, {
    ...from,
    summary: {
      ...from.summary,
      id,
      owner: 'you',
      writable: true,
      location: 'here',
      machine: null,
      forked_from: from.summary.id,
      title: `${from.summary.title} (fork)`,
      agent_state: null,
      review: false,
      created_ms: Date.now(),
      last_ms: Date.now(),
    },
    history,
    byTurn: new Map(from.byTurn),
    status: null,
    comments: [],
    queue: [],
  })
  tell({ event: 'threads' })
  return {
    thread: id,
    checkout: `/home/you/work/ferry/.silt/checkouts/${id}`,
    agent_cwd: `/home/you/work/ferry/.silt/checkouts/${id}`,
    session_id: null,
    mount: null,
    agent: from.summary.agent ?? 'claude',
    start: null,
    unrestored: [],
  }
}

type Body = Record<string, unknown>
type Answer = (at: { ids: string[]; query: URLSearchParams; body: Body }) => unknown

const ofThread =
  (answer: (thread: Thread, body: Body, query: URLSearchParams, ids: string[]) => unknown): Answer =>
  ({ ids, body, query }) =>
    answer(threadAt(ids[0]), body, query, ids)

function decide(id: string, status: string) {
  merges = merges.map((mr) => (mr.id === id ? { ...mr, status, decided_ms: Date.now() } : mr))
  const mr = merges.find((known) => known.id === id)
  if (!mr) throw new Refused(404, 'no such merge request')
  const [target, from] = [threadAt(mr.target), threadAt(mr.fork)]
  target.summary = { ...target.summary, review: false }
  if (status === 'approved') {
    target.files = { ...target.files, ...world.MR_FILES }
    from.summary = { ...from.summary, merged: true }
    // Silt's word to the agent of it, which starts a turn of its own.
    record(target, entry('notice', `${mr.title} was merged into this thread.`))
    record(
      target,
      entry(
        'merge',
        `merged "${mr.title}" from fork ${mr.fork.slice(-12)}: ${mr.summary}\n\n**mira's fork ended with:** ${from.history.at(-1)?.text}`,
      ),
    )
  }
  tell({ event: 'mrs' })
  tell({ event: 'threads' })
  return mr
}

const status: DaemonStatus = {
  server: base.SERVER,
  device: 'workstation',
  servers: [
    { url: base.OPEN_SERVER, user: 'you', device: 'workstation', name: 'Home', sync_error: null },
    { url: base.SERVER, user: 'you', device: 'workstation', name: 'Skerry', sync_error: null },
  ],
  sync_error: null,
  threads: threads.size,
  diverged: [],
  recovered: [],
  version: 'demo',
  recoveries: [],
}

let network = { offline: false, update_checks: true, plan_usage: true, agent_registry: true, model_prices: true }

const theme = (id: string, name: string, shade: string, swatch: string[]): ThemeSummary => ({
  id,
  name,
  family: 'Nous',
  appearance: shade,
  source: 'bundled',
  swatch,
  warnings: [],
  failing: 0,
})

const VOICE: VoiceStatus = {
  helper: false,
  model: false,
  download: null,
  failed: null,
  plan: {
    workspace: 'work',
    workspace_name: 'Skerry',
    engine: 'local',
    refused_local: null,
    refused_elevenlabs: null,
    offline: false,
    own_key: false,
    key: false,
  },
}

const UPDATE: UpdateView = {
  build: { version: 'demo', channel: 'nightly', commit: null, branch: null, dirty: false, source: null },
  update_source: null,
  availability: { kind: 'up_to_date' },
  checked_ms: base.NOW,
  checking: false,
  run: null,
  output: [],
  output_path: '',
  relaunch: false,
}

const NO_COMPUTER: ComputerView = {
  allowed: false,
  state: 'off',
  error: null,
  taken_over: false,
  width: 1280,
  height: 800,
  profile: null,
  network: 'none',
  sync_screenshots: false,
}

/** How much of its plan each agent has used, as its ring in the composer shows. */
function limits(id: string): AgentUsage {
  const used: Record<string, number> = { 'claude-acp': 34, 'codex-acp': 21, 'antigravity-acp': 9 }
  return {
    agent: base.AGENTS.find((agent) => agent.id === id)?.name ?? id,
    plan: null,
    limits: id in used ? [{ name: 'This week', used_percent: used[id], resets_at_ms: base.NOW + 3 * 24 * 3600_000 }] : [],
    page: '',
    unavailable: id in used ? null : 'It has no plan to show here.',
    recorded: false,
    read_ms: Date.now(),
  }
}

function graph(query: URLSearchParams): GraphRow[] {
  const wanted = query.get('q')?.toLowerCase() ?? ''
  const rowOf = ({ summary }: Thread, kind: string, time_ms: number, rest: Partial<GraphRow>): GraphRow => ({
    id: `${summary.id}.${kind}.${time_ms}`,
    kind,
    thread: summary.id,
    family: summary.forked_from ?? summary.id,
    time_ms,
    turn: null,
    text: '',
    other: null,
    status: null,
    owner: summary.owner,
    agent: summary.agent,
    settled: summary.mine.settled,
    commit: null,
    ...rest,
  })
  const rows = [...threads.values()].flatMap((thread) => {
    const { summary, history } = thread
    const forked = summary.forked_from
      ? [rowOf(thread, 'fork', summary.created_ms - 1, { other: summary.forked_from, text: summary.title ?? '' })]
      : []
    const turns = turnsOf(thread)
      .filter((turn) => history[turn.entry ?? 0].origin === 'own')
      .map((turn) => rowOf(thread, 'turn', history[turn.entry ?? 0].time_ms, { turn: turn.number, text: turn.prompt }))
    return [...forked, ...turns]
  })
  const requests = merges.flatMap((mr) => {
    const [from, into] = [threadAt(mr.fork), threadAt(mr.target)]
    const asked = rowOf(from, 'request', mr.opened_ms, { other: mr.target, status: mr.status.split(':')[0], text: mr.title })
    const merged = mr.decided_ms !== null && mr.status === 'approved'
    return merged ? [asked, rowOf(into, 'merge', mr.decided_ms ?? 0, { other: mr.fork, text: mr.title })] : [asked]
  })
  return [...rows, ...requests].filter((row) => row.text.toLowerCase().includes(wanted)).sort((a, b) => b.time_ms - a.time_ms)
}

const none: Answer = () => []

/** Links people made in the demo, which open nothing. */
const links = new Map<string, ThreadLink[]>()

function makeLink(thread: Thread, body: Body): ThreadLink {
  const { id } = thread.summary
  const link: ThreadLink = {
    id: ++made,
    created_ms: Date.now(),
    expires_ms: Date.now() + Number(body.days ?? 7) * 24 * 3600_000,
    frozen: body.frozen === true,
    revoked: false,
    url: `${base.SERVER}/r/demo-link-${made}`,
    artifact: null,
  }
  links.set(id, [...(links.get(id) ?? []), link])
  return link
}

/** What turns changed together: each file from before the first that did to after the last. */
function through(byTurn: Map<number, Files>): Files {
  const files: Files = {}
  for (const [, changed] of [...byTurn].sort(([a], [b]) => a - b))
    for (const [path, file] of Object.entries(changed))
      files[path] = { ...file, before: files[path] ? files[path].before : file.before }
  return files
}

function revert(thread: Thread, turn: number): Reverted {
  const { id } = thread.summary
  stop(thread, 'idle')
  const from = turnsOf(thread)[turn]?.entry ?? thread.history.length
  thread.history = thread.history.map((entry) => (entry.index >= from ? { ...entry, rewound: true } : entry))
  const undone = [...thread.byTurn].filter(([number]) => number > turn)
  const files = [...new Set(undone.flatMap(([, changed]) => Object.keys(changed)))]
  for (const [number] of undone) thread.byTurn.delete(number)
  thread.files = through(thread.byTurn)
  tell({ event: 'lagged' })
  return { thread: id, turn, files, unrestored: [] }
}

function requestChanges(id: string, reason: string) {
  merges = merges.map((mr) => (mr.id === id ? { ...mr, changes_requested: reason } : mr))
  tell({ event: 'mrs' })
  return merges.find((mr) => mr.id === id)
}

/** Each path the demo answers, `:` standing for an id. */
const ROUTES: Record<string, Answer> = {
  'GET /api/threads': () => [...threads.values()].map((thread) => thread.summary),
  'GET /api/projects': () => world.PROJECTS,
  'GET /api/status': () => status,
  'GET /api/workspaces': () =>
    ({
      default: 'work',
      saved: true,
      workspaces: world.WORKSPACES,
      backends: [{ backend: 'bubblewrap', unavailable: null }],
    }) satisfies WorkspacesView,
  'GET /api/inbox': none,
  'GET /api/mrs': () => merges,
  'GET /api/asks': () => world.ASKS,
  'GET /api/agents': () =>
    ({
      agents: base.AGENTS,
      clones: world.PROJECTS.map(({ repo, clone }) => ({ repo, path: clone ?? '' })),
      cloud_agents: [],
    }) satisfies AgentChoices,
  'GET /api/accounts': () => ({ accounts: [], only_default: [], agents: [], key_only: [], error: null }),
  'GET /api/themes': () =>
    ({
      themes: [
        theme('nous-light', 'Nous Light', 'light', ['#f6f1e8', '#efe8da', '#4a3f2e', '#d9883a', '#5f6e2d', '#9b4326']),
        theme('nous-dark', 'Nous Dark', 'dark', ['#1a1714', '#221c17', '#efe6d6', '#dfa055', '#8a9a4c', '#d97a59']),
      ],
      problems: [],
      folder: null,
      appearance,
    }) satisfies ThemeCatalog,
  'GET /api/themes/css': () => ({ css: '' }),
  'PUT /api/appearance': ({ body }) => {
    appearance = body as unknown as typeof appearance
    tell({ event: 'appearance' })
    return 'saved'
  },
  'GET /api/network-settings': () =>
    ({
      settings: network,
      offline_env: false,
      no_update_checks_env: false,
      offline: network.offline,
    }) satisfies NetworkView,
  'PUT /api/network-settings': ({ body }) => {
    network = body as unknown as typeof network
    return 'saved'
  },
  'GET /api/chats/settings': () => ({ dir: null, preset: 'ask_before_commands' }),
  'GET /api/artifacts': () =>
    [...threads.values()].flatMap(({ summary, history }) =>
      history.flatMap((entry) =>
        entry.artifact
          ? [
              {
                thread: summary.id,
                thread_title: summary.title,
                repo: summary.repo,
                owner: summary.owner,
                mine: true,
                artifact: entry.artifact,
                time_ms: entry.time_ms,
                pinned: false,
                archived: false,
              } satisfies ArtifactListed,
            ]
          : [],
      ),
    ),
  ...Object.fromEntries(Object.entries(SETTINGS).map(([path, answer]) => [`GET ${path}`, () => answer])),
  'GET /api/graph': ({ query }) => graph(query),
  'GET /api/usage': ({ query }) => overview([...threads.values()], query),
  'GET /api/threads/:/usage': ofThread(ofOneThread),
  'GET /api/agents/:/usage': ({ ids }) => limits(ids[0]),
  'GET /api/threads/:/computer': () => NO_COMPUTER,
  'GET /api/voice': () => VOICE,
  'GET /api/update': () => UPDATE,
  'GET /api/artifact-settings': () => ({ proxy: false }),
  'GET /api/projects/design-systems': () => ({}),
  'POST /api/client-log': () => null,
  'GET /api/found': none,
  'GET /api/cloud': none,
  'GET /api/cloud/calls': none,
  'GET /api/research': none,
  'GET /api/approvals': ({ query }) => approvals.filter((asked) => !query.get('thread') || asked.thread === query.get('thread')),
  'POST /api/approvals/:': ({ ids, body }) => {
    const asked = approvals.find((known) => String(known.id) === ids[0])
    if (!asked) throw new Refused(404, 'nothing waits')
    approvals = approvals.filter((known) => known !== asked)
    const thread = threadAt(asked.thread)
    void play(thread, afterApproval(asked.tool, body.approve === true))
    tell({ event: 'approvals' })
    return 'answered'
  },
  'GET /api/mcp-proposals': none,
  'GET /api/mcp-servers': none,
  'GET /api/plugins': none,
  'GET /api/design-systems': none,
  'GET /api/clones/branches': () => ['main'],
  'GET /api/large-scans': () => ({ scans: [], dismissed: [] }),
  'GET /api/host-desktop': () => ({ asks: [], driving: null }),
  'GET /api/search': ({ query }) => search(query.get('q') ?? ''),
  'POST /api/agents/start': ({ body }) => start(body as unknown as Parameters<typeof start>[0]),
  'GET /api/threads/:/opened': ofThread(opened),
  'GET /api/threads/:/opened/files': ofThread(() => ({ unwritten: [], waiting: [], handoff: NO_HANDOFF })),
  'GET /api/threads/:/live': ofThread(liveOf),
  'GET /api/threads/:/turns': ofThread(turnsOf),
  'GET /api/threads/:/history': ofThread((thread, _, query) => historyOf(thread, query)),
  'GET /api/threads/:/comments': ofThread((thread) => thread.comments),
  'POST /api/threads/:/comments': ofThread(comment),
  'GET /api/threads/:/queue': ofThread((thread) => thread.queue),
  'GET /api/threads/:/commits': ofThread(({ summary }) => COMMITS[summary.id] ?? []),
  'GET /api/threads/:/links': ({ ids }) => links.get(ids[0]) ?? [],
  'POST /api/threads/:/links': ofThread(makeLink),
  'POST /api/threads/:/visibility': ofThread((thread, body) => {
    thread.summary = { ...thread.summary, visibility: String(body.visibility) }
    tell({ event: 'threads' })
    return 'set'
  }),
  'POST /api/threads/:/revert': ofThread((thread, body) => revert(thread, Number(body.turn))),
  'GET /api/threads/:/turns/:/unrestorable': none,
  'POST /api/threads/:/comments/sent': ofThread((thread, body) => {
    const sent = new Set(body.comments as string[])
    thread.comments = thread.comments.map((comment) => (sent.has(comment.id) ? { ...comment, sent: true } : comment))
    tell({ event: 'thread', thread: thread.summary.id, deltas: thread.history.length })
    return thread.comments
  }),
  'POST /api/threads/:/comments/:/resolve': ofThread((thread, _, __, ids) => {
    thread.comments = thread.comments.map((comment) => (comment.id === ids[1] ? { ...comment, resolved: true } : comment))
    tell({ event: 'thread', thread: thread.summary.id, deltas: thread.history.length })
    return thread.comments.find((comment) => comment.id === ids[1])
  }),
  'POST /api/threads/:/agent/escalation': ofThread((thread, body) => {
    const asked = thread.status?.escalations[0]
    if (asked) void play(thread, afterEscalation(asked, body.allow === true))
    return 'answered'
  }),
  'GET /api/threads/:/unwritten': none,
  'GET /api/threads/:/waiting': none,
  'GET /api/threads/:/mcp-missing': none,
  'GET /api/threads/:/diff/turns': none,
  'GET /api/threads/:/behind': () => ({ files: 0, looking: false }),
  'GET /api/threads/:/handoff': () => NO_HANDOFF,
  'GET /api/threads/:/seen': () => ({ head: 'demo', files: [] }),
  'GET /api/threads/:/access': ofThread(({ summary }) => ({
    calls: [],
    grants: [],
    refused: REFUSED[summary.id] ?? [],
    devices: [],
    folders: [],
    handed: [],
  })),
  'GET /api/threads/:/design-system': () => null,
  'GET /api/threads/:/diff': ofThread((thread, _, query) => diffOf(filesOf(thread, query), query.get('path'))),
  'GET /api/threads/:/diff/stats': ofThread((thread, _, query) => statsOf(filesOf(thread, query), query.get('filter') ?? '')),
  'GET /api/threads/:/files/at': ofThread((thread, _, query) => {
    const path = query.get('path') ?? ''
    const text = thread.files[path]?.after
    if (text === null || text === undefined) throw new Refused(404, "The demo has this file's changed lines, not all of it.")
    return { path, at: 'now', text }
  }),
  'GET /api/threads/:/artifacts/:': ({ ids }) => {
    const blob = world.BLOBS[ids[1]]
    if (!blob) throw new Refused(404, NOT_HERE)
    return blob
  },
  'GET /api/threads/:/viewer': () => ({ id: 'you', level: 'owner', people: { you: 'You' } }),
  'POST /api/threads/:/presence': () => ({ people: [] }),
  'PATCH /api/threads/:/state': ofThread((thread, body) => {
    const { mine } = thread.summary
    const next = {
      ...mine,
      pinned: typeof body.pinned === 'boolean' ? body.pinned : mine.pinned,
      settled: typeof body.settled === 'boolean' ? body.settled : mine.settled,
      seen_ms: body.seen ? Date.now() : mine.seen_ms,
    }
    thread.summary = { ...thread.summary, mine: next }
    tell({ event: 'threads' })
    return next
  }),
  'POST /api/threads/:/agent/prompt': ofThread((thread, body) => (prompt(thread, String(body.text)), 'sent')),
  'POST /api/threads/:/agent/steer': ofThread((thread, body) => (prompt(thread, String(body.text)), 'sent')),
  'POST /api/threads/:/queue': ofThread((thread, body) => (prompt(thread, String(body.text)), 1)),
  'POST /api/threads/:/agent/answer': ofThread((thread, body) => {
    const asked = thread.status?.permissions[0]
    if (!asked) return 'nothing waits'
    if (body.option === null || body.option === undefined) stop(thread, 'idle')
    else void play(thread, afterPermission(asked, body.option === 'allow'))
    return 'answered'
  }),
  'POST /api/threads/:/agent/cancel': ofThread((thread) => (stop(thread, 'idle'), 'stopped')),
  'POST /api/threads/:/agent/interrupt': ofThread((thread) => (stop(thread, 'idle'), 'stopped')),
  'POST /api/threads/:/agent/stop': ofThread((thread) => (stop(thread, 'stopped'), 'stopped')),
  'POST /api/threads/:/agent/preset': ofThread((thread, body) => {
    thread.preset = body.preset as Thread['preset']
    changeStatus(thread, {})
    tell({ event: 'thread', thread: thread.summary.id, deltas: thread.history.length })
    return 'set'
  }),
  'POST /api/threads/:/agent/setting': ofThread((thread, body) => {
    const settings = (thread.status?.settings ?? []).map((setting) =>
      setting.id === body.setting ? { ...setting, current: String(body.value) } : setting,
    )
    changeStatus(thread, { settings })
    return 'set'
  }),
  'POST /api/threads/:/agent/sandbox': ofThread((thread, body) => {
    thread.sandbox = (body.sandbox ?? null) as Thread['sandbox']
    tell({ event: 'thread', thread: thread.summary.id, deltas: thread.history.length })
    return 'set'
  }),
  'POST /api/threads/:/fork': ofThread((thread, body) => fork(thread, body.turn as number | undefined)),
  'GET /api/mrs/:': ({ ids }) => {
    const mr = merges.find((known) => known.id === ids[0])
    if (!mr) throw new Refused(404, 'no such merge request')
    const paths = Object.keys(world.MR_FILES)
    return {
      mr,
      diff: diffOf(world.MR_FILES),
      conflicts: [],
      conversation: threadAt(mr.fork).history.flatMap((entry) =>
        entry.kind === 'user' || entry.kind === 'assistant' ? [{ line: 'entry', kind: entry.kind, text: entry.text }] : [],
      ),
      files: paths.map((path) => ({ path, seen: seenInMr.has(path) })),
      seen_files: seenInMr.size,
      guide: {
        text: 'Start with `missing` in `src/resume.rs`. It keeps the order of `parts`, so uploads go out as before; only the lookup changes.',
        by: 'mira',
      },
      binary_conflicts: [],
    } satisfies MrDetails
  },
  'GET /api/mrs/:/diff/stats': () => statsOf(world.MR_FILES),
  'GET /api/mrs/:/diff': () => diffOf(world.MR_FILES),
  'PUT /api/mrs/:/seen': ({ body }) => {
    if (body.seen) seenInMr.add(String(body.path))
    else seenInMr.delete(String(body.path))
    tell({ event: 'mrs' })
    return 'marked'
  },
  'POST /api/mrs/:/approve': ({ ids }) => decide(ids[0], 'approved'),
  'POST /api/mrs/:/request-changes': ({ ids, body }) => requestChanges(ids[0], String(body.reason ?? '')),
  'POST /api/mrs/:/guide': () => 'The guide is there already.',
  'POST /api/mrs/:/decline': ({ ids, body }) => decide(ids[0], `declined: ${String(body.reason ?? '')}`),
}

function comment(thread: Thread, body: Body): CommentView {
  const on = body.on as { on: string; index?: number; path?: string; start?: number; end?: number }
  const made_: CommentView = {
    id: `comment-${++made}`,
    by: 'you',
    time_ms: Date.now(),
    text: String(body.text),
    resolved: false,
    sent: false,
    location:
      on.on === 'lines'
        ? { at: 'lines', path: on.path ?? '', start: on.start ?? 1, end: on.end ?? 1, outdated: false, before: null }
        : on.on === 'entry'
          ? { at: 'entry', index: on.index ?? 0, excerpt: '' }
          : { at: 'unknown' },
    replies: [],
  }
  thread.comments = [...thread.comments, made_]
  tell({ event: 'thread', thread: thread.summary.id, deltas: thread.history.length })
  return made_
}

function search(words: string): SearchResult[] {
  const wanted = words.trim().toLowerCase()
  if (!wanted) return []
  return [...threads.values()].flatMap(({ summary, history }) => {
    const compacted = history.findIndex((entry) => entry.kind === 'compaction')
    return history
      .filter((entry) => entry.text.toLowerCase().includes(wanted) && ['user', 'assistant', 'thinking'].includes(entry.kind))
      .slice(0, 3)
      .map((entry) => {
        const at = entry.text.toLowerCase().indexOf(wanted)
        return {
          thread: summary.id,
          kind: entry.kind,
          snippet: entry.text.slice(Math.max(0, at - 60), at + wanted.length + 80).replace(/\s+/g, ' '),
          owner: summary.owner,
          status: null,
          repo: summary.repo,
          time_ms: entry.time_ms,
          turn: history.filter((other) => other.kind === 'user' && other.index <= entry.index).length || null,
          before_compaction: entry.index < compacted,
          artifact: null,
        }
      })
  })
}

const routes = Object.entries(ROUTES).map(([route, answer]) => {
  const [method, path] = route.split(' ')
  return { method, path: new RegExp(`^${path.replaceAll(':', '([^/]+)')}$`), answer }
})

function answerTo(method: string, url: URL, body: Body): { status: number; data: unknown } {
  const path = url.pathname.slice(url.pathname.indexOf('/api/'))
  for (const route of routes) {
    const found = route.method === method ? route.path.exec(path) : null
    if (!found) continue
    try {
      const ids = found.slice(1).map(decodeURIComponent)
      return { status: 200, data: route.answer({ ids, query: url.searchParams, body }) }
    } catch (failure) {
      if (failure instanceof Refused) return { status: failure.status, data: { error: failure.message } }
      throw failure
    }
  }
  if (import.meta.env.MODE !== 'production') console.warn('the demo has no answer for', method, path)
  return { status: 404, data: { error: NOT_HERE } }
}

/** Puts the demo's daemon in the place of the network for this page's API. */
export function install() {
  const network_ = window.fetch.bind(window)
  window.fetch = async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : input, document.baseURI)
    if (!url.pathname.includes('/api/')) return network_(input, init)
    const body = typeof init?.body === 'string' ? (JSON.parse(init.body) as Body) : {}
    const { status: code, data } = answerTo(init?.method ?? 'GET', url, body)
    return new Response(JSON.stringify(data), { status: code, headers: { 'Content-Type': 'application/json' } })
  }
  window.WebSocket = DemoSocket as unknown as typeof WebSocket
  void play(threadAt(DIGESTS_THREAD), digestsGoOn())
}

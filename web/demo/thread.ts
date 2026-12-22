// What the demo's threads are made of: the agents, a thread's parts, and how its history is written down.

import type {
  AgentChoice,
  AgentSetting,
  AgentState,
  AgentStatus,
  CommentView,
  HistoryEntry,
  Preset,
  Queued,
  Reach,
  SandboxChoice,
  ThreadSummary,
} from '../src/api.generated'
import type { Files } from './diff'
import type * as s from './script'

export interface Thread {
  summary: ThreadSummary
  history: HistoryEntry[]
  files: Files
  /** What each turn changed, by its number. */
  byTurn: Map<number, Files>
  status: AgentStatus | null
  preset: Preset
  sandbox: SandboxChoice | null
  comments: CommentView[]
  queue: Queued[]
}

export const NOW = Date.now()
export const MINUTE = 60_000
export const HOUR = 60 * MINUTE
export const DAY = 24 * HOUR

/** The servers the demo's person runs, or is a member of: their own, and their employer's. */
export const OPEN_SERVER = 'https://silt.home.example'
export const SERVER = 'https://silt.skerry.example'
export const SILT = 'github.com/Urcra/silt'
export const FERRY = 'github.com/skerry/ferry'
export const NOTES = 'local/field-notes'

const setting = (id: string, name: string, category: string, current: string, choices: [string, string][]): AgentSetting => ({
  id,
  name,
  category,
  current,
  choices: choices.map(([choice, called]) => ({ id: choice, name: called, description: null })),
})

const effort = (current: string) =>
  setting('effort', 'Effort', 'thought_level', current, [
    ['low', 'Low'],
    ['medium', 'Medium'],
    ['high', 'High'],
  ])

const agent = (id: string, name: string, settings: AgentSetting[]): AgentChoice => ({
  id,
  name,
  description: '',
  modes: null,
  settings,
  takes_images: true,
  takes_files: true,
  commands: [],
  accounts: {},
})

export const AGENTS: AgentChoice[] = [
  agent('claude-acp', 'Claude Code', [
    setting('model', 'Model', 'model', 'opus', [
      ['opus', 'Opus'],
      ['sonnet', 'Sonnet'],
      ['haiku', 'Haiku'],
    ]),
    effort('high'),
  ]),
  agent('codex-acp', 'Codex', [
    setting('model', 'Model', 'model', 'gpt-6.2-sol', [
      ['gpt-6.2-sol', 'GPT-6.2 Sol'],
      ['gpt-6.3-astra', 'GPT-6.3 Astra'],
    ]),
    effort('medium'),
  ]),
  agent('antigravity-acp', 'Antigravity', [setting('model', 'Model', 'model', 'neon', [['neon', 'Gemini 4 Neon']])]),
  agent('github-copilot-cli', 'GitHub Copilot', [setting('model', 'Model', 'model', 'auto', [['auto', 'Auto']])]),
  agent('opencode', 'OpenCode', [setting('model', 'Model', 'model', 'sonnet', [['sonnet', 'Sonnet']])]),
  agent('local', 'Silt (local model)', [setting('model', 'Model', 'model', 'qwen', [['qwen', 'Qwen3.6 27B']])]),
]

export const REACH: Reach = {
  backend: 'bubblewrap',
  network: 'gateway',
  hosts: ['api.anthropic.com', 'api.openai.com', 'crates.io', 'static.crates.io', 'registry.npmjs.org'],
  devices: 'none',
  device_nodes: [],
  ranges: [],
  ports: [],
  local_servers: false,
  paths: {},
  gpu: false,
  docker: false,
  ssh_agent: false,
  nested: true,
  handed: false,
}

export function statusOf(id: string, state: AgentState, sandboxed: boolean, rest: Partial<AgentStatus> = {}): AgentStatus {
  const choice = AGENTS.find((known) => known.id === id) ?? AGENTS[0]
  return {
    agent: choice.name,
    agent_id: choice.id,
    state,
    streaming: '',
    thinking: '',
    said_after: null,
    permissions: [],
    questions: [],
    sign_in: null,
    context: { used: 61_400, size: 200_000 },
    error: null,
    modes: null,
    settings: structuredClone(choice.settings),
    takes_images: true,
    takes_files: true,
    commands: [],
    suggestion: null,
    stoppable: [],
    sandbox: sandboxed ? REACH : null,
    computer: false,
    auto_check: null,
    checking: [],
    escalations: [],
    steers: choice.id !== 'antigravity-acp' && choice.id !== 'local',
    waiting_steers: [],
    ...rest,
  }
}

type Given = Pick<ThreadSummary, 'id' | 'title' | 'agent'> & Partial<ThreadSummary>

export function summaryOf(given: Given): ThreadSummary {
  return {
    repo: FERRY,
    created_ms: NOW - 2 * HOUR,
    messages: 0,
    edits: 0,
    shared: false,
    location: 'here',
    forked_from: null,
    owner: 'you',
    collaborators: [],
    writable: true,
    agent_state: null,
    background: 0,
    last_ms: NOW - HOUR,
    merged: false,
    review: false,
    mine: {
      pinned: false,
      snoozed_until: null,
      snoozed_at: null,
      wake_on_activity: false,
      settled: false,
      seen_ms: NOW,
      reviewed_turn: null,
    },
    visibility: null,
    server: SERVER,
    local_only: false,
    workspace: 'work',
    cloud: null,
    cloud_agent: null,
    machine: null,
    terminal: false,
    agent_settings: null,
    computer: false,
    ...given,
  }
}

/** Entries placed in `thread`'s history, each with the seconds after `from` it was made at. */
export function placed(thread: string, from: number, drafts: [number, s.Draft][], start = 0): HistoryEntry[] {
  return drafts.map(([seconds, draft], at) => ({ ...draft, index: start + at, thread, time_ms: from + seconds * 1000 }))
}

/** A thread as its history leaves it; `unread` since the person last looked. */
export function threadOf(
  summary: ThreadSummary,
  history: HistoryEntry[],
  { unread, ...rest }: Partial<Thread> & { unread?: boolean } = {},
): Thread {
  const mine = unread ? { ...summary.mine, seen_ms: summary.last_ms - 1000 } : summary.mine
  const edits = history.filter((entry) => entry.tool?.kind === 'edit').length
  return {
    summary: { ...summary, mine, messages: history.length, edits, agent_state: rest.status?.state ?? summary.agent_state },
    history,
    files: {},
    byTurn: new Map(rest.files ? [[1, rest.files]] : []),
    status: null,
    preset: 'ask_before_commands',
    sandbox: null,
    comments: [],
    queue: [],
    ...rest,
  }
}

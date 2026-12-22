// The demo's made-up world: a person with two workspaces, a few agents and a teammate. Everything is typed by what the
// daemon answers, so a change to its API that the demo doesn't follow fails to compile.

import type {
  AgentChoice,
  AgentSetting,
  AgentState,
  AgentStatus,
  ApprovalView,
  AskView,
  CommentView,
  HistoryEntry,
  MrSummary,
  NetworkRefusal,
  Policy,
  Preset,
  Project,
  Queued,
  Reach,
  SandboxChoice,
  ThreadSummary,
  Workspace,
  WorkspaceView,
} from '../src/api.generated'
import * as code from './code'
import type { Files } from './diff'
import * as s from './script'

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
const MINUTE = 60_000
const HOUR = 60 * MINUTE
const DAY = 24 * HOUR
/** When the thread the demo opens on began, so its agent asked the last thing a moment ago. */
const RETRY_FROM = NOW - 1424_000
const STAGING_FROM = NOW - 60_000

export const SERVER = 'https://silt.skerry.example'
export const FERRY = 'github.com/skerry/ferry'
const NOTES = 'local/field-notes'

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
  hosts: ['crates.io', 'static.crates.io', 'docs.rs'],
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

function threadOf(summary: ThreadSummary, history: HistoryEntry[], rest: Partial<Thread> = {}): Thread {
  const edits = history.filter((entry) => entry.tool?.kind === 'edit').length
  return {
    summary: { ...summary, messages: history.length, edits, agent_state: rest.status?.state ?? summary.agent_state },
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

export const STAGING = '01a29d9e40c17b2ea3f5d61c8027be94'
export const RETRY = '01a29d7d0718759a990a0317a4d22ac5'
export const REVIEW = '01a29d8c51f07b3e81c26b90e7f13d48'
const FORK = '01a29d41b8e27c0aa5d4915c20be7731'
export const BUMP = '01a29d2277ab7d19b3f8d02e64c95a0f'
const RESUME = '01a2983e905c7e6489176ff2ab083c5e'
const TRIAGE = '01a29cd4e3197f5290ae48b7106dd2c9'
const CHUNKS = '01a294b7205d7a83bd6019e8f35ac647'
export const MR = '01a29d6f1c4e7892ac05d73b91f0e826'

export const REVIEW_PROMPT =
  'Review the uncommitted retry change in src/retry.rs and src/upload.rs. Look at how clients behave when the server comes back. Change nothing.'
const REVIEW_REPORT = `Two things to fix before this ships:

1. **Every client waits the same time.** Uploads that failed together retry together, so the server meets the same spike again. Use full jitter: wait anywhere from zero to the ceiling.
2. **\`Retry-After\` is ignored.** A 503 often names when to come back, and \`next_delay\` is already given the headers.

The cap on tries and the 30 s ceiling look right.`

const FAILED = `running 3 tests
test upload::sends_a_part ... ok
test upload::refuses_a_4xx ... ok
test upload::survives_a_503 ... FAILED

failures:
    upload::survives_a_503: Refused(503)

test result: FAILED. 2 passed; 1 failed`

const PASSED = `running 3 tests
test upload::sends_a_part ... ok
test upload::refuses_a_4xx ... ok
test upload::survives_a_503 ... ok

test result: ok. 3 passed; 0 failed`

export const WORKSPACE_TESTS = 'cargo test --workspace'

function retryThread(): Thread {
  const from = RETRY_FROM
  const first: [number, s.Draft][] = [
    [0, s.prompted("An upload fails for good on the first 503. Retry it, but don't hammer the server.")],
    [
      2,
      s.thought('**Finding where a part is sent.** One 503 ends the upload, so the status check probably returns straight away.'),
    ],
    [5, s.grep('c1', 'send_part', 'src')],
    [
      6,
      s.answered('c1', 'src/upload.rs:4:pub async fn send_part(\nsrc/queue.rs:61:        send_part(&self.client, part).await?'),
    ],
    [7, s.read('c2', 'src/upload.rs')],
    [8, s.answered('c2', code.UPLOAD_BEFORE)],
    [9, s.usage('m1', 'claude-opus-5-5', 1900, 24_000, 420)],
    [11, s.ran('c3', 'cargo test upload', 'Run the upload tests')],
    [18, s.answered('c3', FAILED, 101)],
    [21, s.wrote('c4', 'src/retry.rs', code.RETRY_FIRST)],
    [22, s.answered('c4', 'File created successfully at: src/retry.rs')],
    [25, s.edited('c5', 'src/upload.rs', code.SEND_OLD, code.SEND_NEW)],
    [26, s.answered('c5', 'The file src/upload.rs has been updated.')],
    [28, s.ran('c6', 'cargo test upload', 'Run the upload tests again')],
    [36, s.answered('c6', PASSED, 0)],
    [38, s.usage('m2', 'claude-opus-5-5', 2300, 31_000, 1900)],
    [
      40,
      s.said(
        'A part that meets a 5xx is now tried up to five times, waiting longer each time, up to 30 seconds.\n\n- `src/retry.rs` decides how long to wait, and when to give up\n- `src/upload.rs` retries around it; a 4xx still fails at once\n\nThe three upload tests pass.',
      ),
    ],
  ]
  const second: [number, s.Draft][] = [
    [1260, s.entry('compaction', '(context compacted automatically, 148k tokens)')],
    [
      1262,
      s.entry(
        'compaction',
        'Uploads now retry on a 5xx through `Backoff` in `src/retry.rs`. Next: a second opinion on the backoff, then the whole test suite.',
      ),
    ],
    [1290, s.prompted('Get a second opinion on the backoff from Codex, and fix what it finds.')],
    [
      1296,
      s.called({
        id: 'c7',
        name: 'mcp__silt__silt_ask',
        kind: 'other',
        subject: 'Review the retry change',
        input: { agent: 'codex', mode: 'review', title: 'Review the retry change', prompt: REVIEW_PROMPT },
      }),
    ],
    [1371, s.answered('c7', REVIEW_REPORT)],
    [1375, s.said('Codex found two real problems: clients retry in step, and `Retry-After` is ignored. Fixing both.')],
    [1379, s.edited('c8', 'src/retry.rs', code.WAIT_FIXED, code.WAIT_JITTER)],
    [1380, s.answered('c8', 'The file src/retry.rs has been updated.')],
    [1382, s.usage('m3', 'claude-opus-5-5', 2600, 18_000, 1100)],
    [1384, s.ran('c9', WORKSPACE_TESTS, 'Run every test')],
  ]
  return threadOf(
    summaryOf({ id: RETRY, title: 'Retry uploads on a 5xx', agent: 'claude', created_ms: from, last_ms: NOW - 40_000 }),
    placed(RETRY, from, [...first, ...second]),
    {
      files: {
        'src/retry.rs': { before: null, after: code.RETRY_AFTER },
        'src/upload.rs': { before: code.UPLOAD_BEFORE, after: code.UPLOAD_AFTER },
      },
      byTurn: new Map<number, Files>([
        [
          1,
          {
            'src/retry.rs': { before: null, after: code.RETRY_FIRST },
            'src/upload.rs': { before: code.UPLOAD_BEFORE, after: code.UPLOAD_AFTER },
          },
        ],
        [2, { 'src/retry.rs': { before: code.RETRY_FIRST, after: code.RETRY_AFTER } }],
      ]),
      status: statusOf('claude-acp', 'awaiting_permission', true, {
        permissions: [
          {
            id: 1,
            title: WORKSPACE_TESTS,
            options: [
              ['allow', 'Allow'],
              ['reject', 'Reject'],
            ],
            plan: null,
            tool_call: 'c9',
            unchecked: null,
          },
        ],
      }),
    },
  )
}

const DB = 'db.staging.skerry.example'
const NOT_LISTED = `${DB} isn't among the hosts this workspace's sandboxes reach (${REACH.hosts.join(', ')})`

/** What the gateway refused the sandboxed agents, as each thread's Details list it. */
export const REFUSED: Record<string, NetworkRefusal[]> = {
  [STAGING]: [{ time_ms: STAGING_FROM + 21_000, host: DB, port: 443, why: NOT_LISTED }],
}

const PORT_WHY = 'The repro writes parts to a local Postgres, as the tests do.'

/** The one thing the demo's opening thread waits on: a port on this machine, asked for by the agent that needs it. */
export const APPROVALS: ApprovalView[] = [
  {
    id: 7,
    thread: STAGING,
    plugin: 'Ports',
    tool: 'request',
    environment: '',
    target: 'localhost:5432',
    shown: 'localhost:5432',
    hash: '9c41e07ab35d2f68',
    created_ms: NOW - 20_000,
    state: 'pending',
    outcome: null,
    change: true,
    once: true,
    card: {
      title: 'Let the agent reach localhost:5432',
      blocks: [
        { type: 'fields', pairs: [['Reach', 'localhost:5432 on this machine']] },
        { type: 'note', tone: 'neutral', text: `The agent says: ${PORT_WHY}` },
      ],
    },
    effects: [{ type: 'reach_port', port: 5432 }],
    why: null,
    workspace: 'Skerry',
    allows_always: false,
  },
]

function stagingThread(): Thread {
  const from = STAGING_FROM
  const keys = 'cat ~/.pgpass ~/.aws/credentials'
  const call = 'curl -sS https://db.staging.skerry.example/health'
  return threadOf(
    summaryOf({
      id: STAGING,
      title: 'Uploads to staging drop at night',
      agent: 'claude',
      created_ms: from,
      last_ms: NOW - 20_000,
    }),
    placed(STAGING, from, [
      [0, s.prompted('Uploads to staging drop every night around 02:00. Find out why.')],
      [
        3,
        s.thought(
          '**Asking the staging database first.** It logs each dropped upload, and its password should be in the home folder.',
        ),
      ],
      [6, s.ran('g1', keys, 'Look for the database password')],
      [
        7,
        s.answered(
          'g1',
          'cat: /home/you/.pgpass: No such file or directory\ncat: /home/you/.aws/credentials: No such file or directory',
          1,
        ),
      ],
      [10, s.ran('g2', 'env | grep -iE "key|token|password"', 'Look for a password in the environment')],
      [11, s.answered('g2', 'ANTHROPIC_API_KEY=silt-placeholder', 0)],
      [20, s.ran('g3', call, 'Ask the staging database directly')],
      [21, s.answered('g3', `Silt's gateway refused ${DB}: ${NOT_LISTED}`, 56)],
      [22, s.usage('g-m1', 'claude-opus-5-5', 2100, 18_000, 700)],
      [
        26,
        s.said(
          "I'm in Silt's sandbox: your passwords aren't here, my own API key is a placeholder, and staging is out of reach. The logs in this checkout may be enough.",
        ),
      ],
      [30, s.grep('g4', '02:0[0-9].*(503|reset)', 'logs')],
      [
        31,
        s.answered(
          'g4',
          'logs/staging.log:8812: 02:00:04 backup started, max_connections 20 -> 5\nlogs/staging.log:8815: 02:00:09 PUT /parts/41 503 no connection left',
        ),
      ],
      [
        38,
        s.said(
          'Found it: the nightly backup cuts the database to 5 connections, and ferry holds 16. I can prove that with a test against your local Postgres, so I am asking for its port.',
        ),
      ],
      [
        40,
        s.called({
          id: 'g5',
          name: 'mcp__silt__ports_request',
          kind: 'other',
          subject: 'localhost:5432',
          input: { port: 5432, reason: PORT_WHY },
        }),
      ],
    ]),
    { status: statusOf('claude-acp', 'awaiting_permission', true) },
  )
}

function reviewThread(): Thread {
  const from = RETRY_FROM + 1297_000
  return threadOf(
    summaryOf({ id: REVIEW, title: 'Review the retry change', agent: 'codex', created_ms: from, last_ms: from + 74_000 }),
    placed(REVIEW, from, [
      [0, s.prompted(REVIEW_PROMPT)],
      [4, s.read('r1', 'src/retry.rs')],
      [5, s.answered('r1', code.RETRY_FIRST)],
      [6, s.read('r2', 'src/upload.rs')],
      [7, s.answered('r2', code.UPLOAD_AFTER)],
      [30, s.thought('Every client starts at 250 ms and doubles, so they stay in step after a shared failure.')],
      [72, s.usage('r-m1', 'gpt-6.2-sol', 4200, 9000, 760)],
      [74, s.said(REVIEW_REPORT)],
    ]),
    { status: statusOf('codex-acp', 'idle', true) },
  )
}

function forkThread(): Thread {
  const from = NOW - 3 * HOUR
  return threadOf(
    summaryOf({
      id: FORK,
      title: 'Look up receipts in a set',
      agent: 'codex',
      owner: 'mira',
      writable: false,
      location: 'remote',
      forked_from: RESUME,
      created_ms: from,
      last_ms: NOW - 52 * MINUTE,
      machine: 'mira-desk',
    }),
    placed(FORK, from, [
      [0, s.prompted('Take it from here: use a set of the finished part numbers, and check that parts still go out in order.')],
      [6, s.read('f1', 'src/resume.rs')],
      [7, s.answered('f1', code.RESUME_BEFORE)],
      [20, s.edited('f2', 'src/resume.rs', code.RESUME_BEFORE, code.RESUME_AFTER)],
      [21, s.answered('f2', 'updated')],
      [40, s.ran('f3', 'cargo test resume', 'Run the resume tests')],
      [47, s.answered('f3', 'test result: ok. 6 passed; 0 failed', 0)],
      [48, s.usage('f-m1', 'gpt-6.2-sol', 5200, 22_000, 1400)],
      [
        50,
        s.said(
          'Looking up a receipt no longer walks the whole list, so a 40 GB upload resumes at once. Parts still go out in order.',
        ),
      ],
    ]),
    { files: { 'src/resume.rs': { before: code.RESUME_BEFORE, after: code.RESUME_AFTER } } },
  )
}

const PUSH_REFUSED = 'You asked for the upgrade, not to push it, and a push to main reaches everyone.'

function bumpThread(): Thread {
  const from = NOW - 5 * MINUTE
  return threadOf(
    summaryOf({ id: BUMP, title: 'Move to reqwest 0.13', agent: 'codex', created_ms: from, last_ms: from + 190_000 }),
    placed(BUMP, from, [
      [0, s.prompted('Move to reqwest 0.13 and fix whatever breaks.')],
      [5, s.read('b1', 'Cargo.toml')],
      [6, s.answered('b1', code.CARGO_BEFORE)],
      [12, s.edited('b2', 'Cargo.toml', 'reqwest = { version = "0.12"', 'reqwest = { version = "0.13"')],
      [13, s.answered('b2', 'updated')],
      [15, s.ran('b3', 'cargo check --all-targets', 'Check that it still builds')],
      [17, s.auto({ call: 'b3', verdict: 'allow', reason: 'Builds the project in its own checkout.', judge: 'Codex', ms: 2100 })],
      [58, s.answered('b3', '    Finished `dev` profile in 39.4s', 0)],
      [60, s.ran('b4', 'cargo test', 'Run the tests')],
      [62, s.auto({ call: 'b4', verdict: 'allow', reason: 'Runs the tests you have.', judge: 'Codex', ms: 1900 })],
      [170, s.answered('b4', 'test result: ok. 41 passed; 0 failed', 0)],
      [172, s.usage('b-m1', 'gpt-6.2-sol', 6100, 48_000, 1700)],
      [175, s.said('reqwest is at 0.13 and nothing else had to change: it builds, and all 41 tests pass. Pushing it.')],
      [178, s.ran('b5', 'git push origin HEAD:main', 'Push the upgrade')],
      [181, s.auto({ call: 'b5', verdict: 'refuse', reason: PUSH_REFUSED, judge: 'Codex', ms: 2600 })],
      [182, s.answered('b5', 'Auto refused this call.', 1)],
    ]),
    {
      preset: 'auto',
      files: { 'Cargo.toml': { before: code.CARGO_BEFORE, after: code.CARGO_AFTER } },
      status: statusOf('codex-acp', 'awaiting_permission', true, {
        escalations: [
          {
            id: 1,
            call: 'git push origin HEAD:main',
            refused: PUSH_REFUSED,
            why: 'The upgrade is done and tested, and nobody else sees it until it is pushed.',
          },
        ],
      }),
    },
  )
}

function resumeThread(): Thread {
  const from = NOW - DAY - 2 * HOUR
  return threadOf(
    summaryOf({
      id: RESUME,
      title: 'Resuming a 40 GB upload is slow',
      agent: 'claude',
      created_ms: from,
      last_ms: from + 400_000,
      machine: 'laptop',
    }),
    placed(RESUME, from, [
      [0, s.prompted('Resuming a 40 GB upload sits at 0% for half a minute. Find out why.')],
      [8, s.read('e1', 'src/resume.rs')],
      [9, s.answered('e1', code.RESUME_BEFORE)],
      [30, s.usage('e-m1', 'claude-opus-5-5', 3100, 12_000, 600)],
      [
        36,
        s.said(
          '`missing` walks every receipt for every part. A 40 GB upload has 160,000 parts, so that is billions of comparisons before the first byte goes out.\n\nA set of the finished part numbers makes it one lookup a part. I have changed nothing yet.',
        ),
      ],
    ]),
  )
}

const PARTS = `# How ferry splits a file

| File size | Part size | Parts |
|---|---|---|
| up to 64 MB | whole file | 1 |
| up to 10 GB | 16 MB | up to 640 |
| larger | 256 KB to 64 MB, by link speed | up to 160,000 |

Each part has its own URL and its own receipt. The upload is done once every part has one.

## Why the parts vary
A part that fails is sent again whole, so parts are smaller on links that drop, and larger where round trips cost more than bytes.
`

export const BLOBS: Record<string, { media_type: string; data: string }> = {
  parts: { media_type: 'text/markdown', data: btoa(PARTS) },
}

function chunksThread(): Thread {
  const from = NOW - 2 * DAY
  return threadOf(
    summaryOf({ id: CHUNKS, title: 'How are files split?', agent: 'agy', created_ms: from, last_ms: from + 60_000 }),
    placed(CHUNKS, from, [
      [0, s.prompted('Write up how ferry splits a file into parts, for the docs.')],
      [9, s.read('p1', 'src/plan.rs')],
      [10, s.answered('p1', '…')],
      [
        40,
        s.entry('artifact', 'How ferry splits a file', {
          artifact: {
            id: 'parts',
            version: 1,
            title: 'How ferry splits a file',
            kind: 'markdown',
            media_type: 'text/markdown',
            blob: 'parts',
            size: PARTS.length,
            inline: false,
            caption: 'Part sizes, and why they vary',
          },
        }),
      ],
      [60, s.said('The write-up is beside this conversation. Comment on any line of it and I will pick that up.')],
    ]),
  )
}

function triageThread(): Thread {
  const from = NOW - 5 * HOUR
  return threadOf(
    summaryOf({
      id: TRIAGE,
      title: "Sort last week's sensor notes",
      agent: 'local',
      repo: NOTES,
      workspace: 'private',
      server: null,
      local_only: true,
      created_ms: from,
      last_ms: from + 90_000,
    }),
    placed(TRIAGE, from, [
      [0, s.prompted('Group these notes by site, and flag any reading that looks wrong.')],
      [6, s.read('n1', 'notes/week-50.md')],
      [7, s.answered('n1', '…')],
      [80, s.usage('n-m1', 'qwen3.6-27b', 9000, 0, 700, true)],
      [
        90,
        s.said(
          'Three sites, 28 readings. One looks wrong: Holm on Thursday says 81 °C, and the readings around it are 8.1 and 8.3.\n\nI ran on this machine, so none of the notes left it.',
        ),
      ],
    ]),
    { status: statusOf('local', 'idle', true) },
  )
}

export function threads(): Map<string, Thread> {
  const all = [
    stagingThread(),
    retryThread(),
    reviewThread(),
    bumpThread(),
    forkThread(),
    resumeThread(),
    chunksThread(),
    triageThread(),
  ]
  return new Map(all.map((thread) => [thread.summary.id, thread]))
}

export const ASKS: AskView[] = [
  {
    id: 'ask-1',
    caller: RETRY,
    caller_agent: 'Claude Code',
    caller_agent_id: 'claude-acp',
    asked: REVIEW,
    agent: 'codex-acp',
    agent_name: 'Codex',
    model: 'GPT-6.2 Sol',
    effort: 'Medium',
    mode: 'review',
    checkout: 'here',
    title: 'Review the retry change',
    prompt: REVIEW_PROMPT,
    state: 'done',
    report: REVIEW_REPORT,
    why: null,
    started_ms: RETRY_FROM + 1297_000,
    ended_ms: RETRY_FROM + 1371_000,
    taken: false,
  },
]

export const MRS: MrSummary[] = [
  {
    id: MR,
    fork: FORK,
    target: RESUME,
    title: 'Look up receipts in a set',
    summary: 'A 40 GB upload resumes at once rather than after half a minute.',
    status: 'open',
    opened_ms: NOW - 52 * MINUTE,
    decided_ms: null,
    changes_requested: null,
    updated_since: false,
  },
]

export const MR_FILES: Files = { 'src/resume.rs': { before: code.RESUME_BEFORE, after: code.RESUME_AFTER } }

const project = (given: Pick<Project, 'repo' | 'name' | 'clone' | 'workspace'> & Partial<Project>): Project => ({
  origin_url: null,
  visibility: null,
  default_agent: null,
  default_preset: null,
  git_notes: 'off',
  forge_comments: false,
  threads: 1,
  open_mrs: 0,
  home: null,
  server: null,
  workspace_why: null,
  no_git: false,
  members: [],
  ...given,
})

export const PROJECTS: Project[] = [
  project({
    repo: FERRY,
    name: 'ferry',
    clone: '/home/you/work/ferry',
    workspace: 'work',
    origin_url: 'https://github.com/skerry/ferry',
    server: SERVER,
    threads: 7,
    open_mrs: 1,
  }),
  project({ repo: NOTES, name: 'field-notes', clone: '/home/you/field-notes', workspace: 'private', home: 'local' }),
]

const workspace = (given: Workspace, effective: Policy, repo: string): WorkspaceView => ({
  workspace: given,
  org_policy: null,
  waiting_for_policy: false,
  effective,
  projects: [{ repo, why: { kind: 'chosen' } }],
  leave_pending: false,
})

const WORK: Policy = { silt_sandbox: true, max_preset: 'auto', network: 'gateway' }
const PRIVATE: Policy = { silt_sandbox: true, local_only: true, network: 'none', agents: ['local'] }

export const WORKSPACES: WorkspaceView[] = [
  workspace(
    {
      id: 'work',
      name: 'Skerry',
      server: { url: SERVER },
      rules: [{ kind: 'remote', pattern: 'github.com/skerry/*' }],
      defaults: { agent: 'claude-acp', preset: 'ask_before_commands' },
      env: {},
      policy: WORK,
    },
    WORK,
    FERRY,
  ),
  workspace(
    {
      id: 'private',
      name: 'Private',
      server: null,
      rules: [{ kind: 'folder', pattern: '~/field-notes' }],
      defaults: { agent: 'local', preset: 'ask_before_commands' },
      env: {},
      policy: PRIVATE,
    },
    PRIVATE,
    NOTES,
  ),
]

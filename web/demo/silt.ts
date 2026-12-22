// The demo's open-source workspace: a week of work on Silt itself. The changes are real commits (`patches.ts`); the
// conversations around them are made up.

import type { ApprovalView, Card, CommitView, NetworkRefusal } from '../src/api.generated'
import { statsOf } from './diff'
import { FINDER, FINDER_FIRST, FINDER_SECOND, IMPORTS, PORTS, SIGN, ZOOM, making, under } from './patches'
import * as s from './script'
import { HOUR, MINUTE, NOW, OPEN_SERVER, REACH, SILT, type Thread, placed, statusOf, summaryOf, threadOf } from './thread'

export const PORTS_THREAD = '01a29d9e40c17b2ea3f5d61c8027be94'
export const DIGESTS_THREAD = '01a29d8f3b0e7c51b2d9406e8fa713c5'
export const SIGN_THREAD = '01a29d2277ab7d19b3f8d02e64c95a0f'
const FINDER_THREAD = '01a29d61c9d87a04915fe3b07c42a86d'
const ZOOM_THREAD = '01a29d1b6e437f28a0c58d19e7b3f402'
const IMPORTS_THREAD = '01a29c70d5127e96bc3a8f4401d96eb7'

const inSilt = { repo: SILT, workspace: 'open', server: OPEN_SERVER }
const OPUS = 'claude-opus-5-5'
const SOL = 'gpt-6.2-sol'

/** Drafts one after another, `every` seconds apart from `start`. */
const after = (start: number, every: number, drafts: s.Draft[]): [number, s.Draft][] =>
  drafts.map((draft, at) => [start + at * every, draft])

const BRANCH = 'feat/sandbox-ports-by-request'
const COMMIT = 'b9eb83cd637901588bdb79a2a9c84d165d1a14f5'
const SUBJECT = 'feat(sandbox): an agent asks to reach a port on this machine, as it asks for a folder'

const portsTurns = {
  1: under(
    PORTS,
    'crates/silt-workspace',
    'crates/silt-plugin',
    'plugins',
    'crates/silt-daemon/src/folders.rs',
    'crates/silt-shipped',
  ),
  2: under(PORTS, 'crates/silt-daemon', 'crates/silt-fake-agent', 'web'),
  3: under(PORTS, 'crates/silt-cli', 'docs', 'changes'),
}
// What the first turn made isn't the second's too.
for (const path of Object.keys(portsTurns[1])) delete portsTurns[2][path]

function portsThread(): Thread {
  const from = NOW - 3 * HOUR - 12 * MINUTE
  const edit = (path: string, id: string) => making(PORTS, path, id)
  const first = after(0, 21, [
    s.prompted(
      "#1112: agents in the sandbox can't reach the postgres i have running, so anything that touches the db just gives up. can they ask for a port the same way they ask for a folder?",
    ),
    s.ran('a1', 'gh issue view 1112 --comments', 'Read the issue'),
    s.answered(
      'a1',
      `Silt's gateway refused api.github.com: api.github.com isn't among the hosts this workspace's sandboxes reach (${REACH.hosts.join(', ')})`,
      1,
    ),
    s.called({
      id: 'a2',
      name: 'mcp__silt__github_issue_read',
      kind: 'other',
      subject: 'Urcra/silt #1112',
      input: { repo: 'Urcra/silt', issue: 1112 },
    }),
    s.answered(
      'a2',
      'Sandboxed agents cannot reach services on localhost. Opened by a user running Postgres in Docker. 3 comments.',
    ),
    ...s.delegated(
      'a3',
      'How folder requests work',
      'Trace a folder request from the tool call to the agent restarting with it. Name each file and function on the way.',
      [
        s.grep('a3-1', 'folders_request|Effect::Reach', 'crates plugins'),
        s.answered(
          'a3-1',
          'plugins/folders/src/lib.rs\ncrates/silt-daemon/src/folders.rs\ncrates/silt-daemon/src/plugins/wasm.rs\ncrates/silt-workspace/src/folders.rs',
        ),
        s.read('a3-2', 'crates/silt-daemon/src/folders.rs'),
        s.answered('a3-2', ''),
        s.read('a3-3', 'crates/silt-daemon/src/plugins/wasm.rs'),
        s.answered('a3-3', ''),
      ],
      "The plugin prepares a call with `Effect::Reach`. `with_folder_rules` in `plugins/wasm.rs` answers from the workspace's rules, or a card asks the person. Once allowed, `folders.rs` records a grant for the run and marks a restart, which `acp.rs` does when the turn ends. A port could take the same path with an effect of its own.",
    ),
    s.usage('m1', OPUS, 5200, 148_000, 2900),
    s.said(
      'Yes, and most of it is there already. A folder request is a plugin call with an effect Silt checks, then a grant, then a restart. A port can be the same: a `Ports` plugin, a `ReachPort` effect, and rules per workspace that answer first.\n\nOn Linux the agent has a `localhost` of its own, so the port is relayed in. On macOS the Seatbelt profile allows it. Starting with the rules, as the rest hangs off them.',
    ),
    s.planned('a4', [
      ['Port rules in the workspace policy, an org only tightens', 'completed'],
      ['ReachPort effect and the reach interface', 'completed'],
      ['The Ports plugin', 'completed'],
      ['Grants, and the restart with them', 'completed'],
    ]),
    ...edit('crates/silt-workspace/src/ports.rs', 'a5'),
    ...edit('crates/silt-workspace/src/policy.rs', 'a6'),
    s.ran('a7', 'cargo nextest run -p silt-workspace', 'Run the workspace tests'),
    s.answered('a7', '    Starting 84 tests across 1 binary\n     Summary [   0.412s] 84 tests run: 84 passed, 0 skipped', 0),
    ...edit('crates/silt-plugin/src/effect.rs', 'a8'),
    ...edit('crates/silt-plugin-api/wit/world.wit', 'a9'),
    ...edit('crates/silt-plugin-host/src/state.rs', 'a10'),
    ...edit('plugins/ports/src/lib.rs', 'a11'),
    ...edit('plugins/ports/silt-plugin.toml', 'a12'),
    ...edit('crates/silt-daemon/src/folders.rs', 'a13'),
    s.usage('m2', OPUS, 9800, 412_000, 11_800),
    s.ran('a14', 'cargo nextest run -p silt-plugin -p silt-plugin-host -p silt-daemon folders', 'Run the plugin and grant tests'),
    s.answered(
      'a14',
      '    Starting 61 tests across 3 binaries (702 tests skipped)\n     Summary [   6.830s] 61 tests run: 61 passed, 702 skipped',
      0,
    ),
    s.said(
      "An agent can now call `ports_request` with a port and a reason. The workspace's rules answer, or a card asks you, and the grant lasts for that run unless you say otherwise.\n\nNot done yet: the daemon doesn't apply the rules to the call, and Silt's own web UI port isn't protected. **An agent that could reach that one could approve its own requests**, so it has to be refused whatever the rules say.",
    ),
  ])
  const second = after(2760, 24, [
    s.prompted(
      "right, never hand over our own port. what about integration tests though, they bind random ports so you can't name one",
    ),
    s.thought(
      "**Random ports can't be asked for one at a time.** Either everything on localhost, or everything that wasn't listening before the agent started.",
    ),
    ...s.questioned(
      'b1',
      'Local servers',
      'What should a request for local servers cover?',
      [
        [
          'Ports opened after the agent starts',
          'Leaves out what was listening already, and well-known services such as databases',
        ],
        ['Every port on localhost', 'Simplest, but it hands over your databases and anything else you run'],
        ['Only ports the agent opened itself', 'Strictest. On macOS there is no way to tell who opened one'],
      ],
      'Ports opened after the agent starts',
    ),
    ...edit('crates/silt-daemon/src/plugins/wasm.rs', 'b2'),
    ...edit('crates/silt-daemon/src/plugins/calls.rs', 'b3'),
    ...edit('crates/silt-daemon/src/front.rs', 'b4'),
    s.ran('b5', 'cargo nextest run -p silt-daemon plugins', "Run the daemon's plugin tests"),
    s.answered(
      'b5',
      '        FAIL [   1.204s] silt-daemon plugins::calls::tests::an_agent_asks_for_a_port_and_the_workspaces_rules_answer_first\n\n    panicked at crates/silt-daemon/src/plugins/calls.rs:1247:\n    not refused\n\n     Summary [  11.377s] 47 tests run: 46 passed, 1 failed, 655 skipped',
      100,
    ),
    s.thought("**The rule was read after the plugin's own.** The plugin says ask, and `never` has to win over that."),
    ...making(under(PORTS, 'crates/silt-daemon/src/plugins/wasm.rs'), 'crates/silt-daemon/src/plugins/wasm.rs', 'b6'),
    s.ran('b7', 'cargo nextest run -p silt-daemon plugins', 'Run them again'),
    s.answered('b7', '     Summary [  10.962s] 47 tests run: 47 passed, 655 skipped', 0),
    ...edit('crates/silt-fake-agent/src/main.rs', 'b8'),
    ...edit('web/src/components/PluginCard.tsx', 'b9'),
    s.usage('m3', OPUS, 7400, 388_000, 8600),
    s.said(
      "Local servers are now every port but those listening when the agent starts, well-known services' and Silt's own. The order of the checks was wrong at first: a `never` in the workspace lost to the plugin's own `ask`. It wins now, and there is a test for it.\n\n`silts_own_port_is_never_handed_over` covers the web UI's port, with a rule that allows it.",
    ),
  ])
  const third = after(6900, 26, [
    s.entry('compaction', '(context compacted automatically, 171k tokens)'),
    s.entry(
      'compaction',
      "Ports by request works through the daemon: rules, effect, plugin, grants and the restart. Silt's own port is refused. Left: the `--ask-ports` option, the end-to-end test with a real sandbox, the guide and a changelog entry.",
    ),
    s.prompted('good. now the cli flag, an e2e that really connects from inside the sandbox, and docs'),
    ...edit('crates/silt-cli/src/workspace.rs', 'c1'),
    ...edit('crates/silt-cli/tests/e2e.rs', 'c2'),
    s.ran('c3', 'cargo nextest run -p silt-cli --test e2e a_sandboxed_agent_asks_for_a_port', 'Run the new end-to-end test'),
    s.answered(
      'c3',
      '        PASS [   9.318s] silt-cli::e2e a_sandboxed_agent_asks_for_a_port_and_is_restarted_with_it\n     Summary [   9.321s] 1 test run: 1 passed, 212 skipped',
      0,
    ),
    ...edit('docs/guide/sandbox.md', 'c4'),
    ...edit('docs/guide/workspaces.md', 'c5'),
    ...edit('changes/1112-ports-by-request.added.md', 'c6'),
    s.ran('c7', 'UPDATE_CLI_REFERENCE=1 cargo test -p silt-cli --test reference', 'Take the command reference again'),
    s.answered('c7', 'test result: ok. 2 passed; 0 failed', 0),
    s.usage('m4', OPUS, 6100, 254_000, 6900),
    s.said(
      'The e2e starts two servers on this machine, allows one port, and connects from inside the sandbox. The allowed one answers after the restart, and the other stays closed.\n\nThe rule is `--ask-ports 5432:ask,6379:never,local-servers:ask`, and the guide has a section on it.',
    ),
  ])
  const last = after(11_240, 12, [
    s.prompted('lgtm. run clippy, commit, push it and open a draft'),
    s.ran('d1', 'cargo clippy --workspace --all-targets -- -D warnings', 'Lint everything'),
    s.answered('d1', '    Finished `dev` profile [unoptimized + debuginfo] target(s) in 1m 52s', 0),
    s.ran(
      'd2',
      `git switch -c ${BRANCH} && git add -A && git commit -q -m "$(cat /tmp/msg)" && git log --oneline -1`,
      'Commit it on a branch',
    ),
    s.answered('d2', `${COMMIT.slice(0, 8)} ${SUBJECT}`, 0),
    s.usage('m5', OPUS, 2100, 96_000, 640),
    s.called({
      id: 'd3',
      name: 'mcp__silt__github_push',
      kind: 'other',
      subject: `${BRANCH} to Urcra/silt`,
      input: { repo: 'Urcra/silt', branch: BRANCH },
    }),
  ])
  return threadOf(
    summaryOf({
      ...inSilt,
      id: PORTS_THREAD,
      title: 'Let sandboxed agents ask for a port',
      agent: 'claude',
      created_ms: from,
      last_ms: NOW - 25_000,
    }),
    placed(PORTS_THREAD, from, [...first, ...second, ...third, ...last]),
    {
      files: PORTS,
      byTurn: new Map(Object.entries(portsTurns).map(([turn, files]) => [Number(turn), files])),
      status: statusOf('claude-acp', 'awaiting_permission', true, { context: { used: 88_300, size: 200_000 } }),
    },
  )
}

export const COMMITS: Record<string, CommitView[]> = {
  [PORTS_THREAD]: [{ commit: COMMIT, subject: SUBJECT, branch: BRANCH, turn: 4, time_ms: NOW - 40_000, member: null }],
}

export const REFUSED: Record<string, NetworkRefusal[]> = {
  [PORTS_THREAD]: [
    {
      time_ms: NOW - 3 * HOUR - 11 * MINUTE,
      host: 'api.github.com',
      port: 443,
      why: `api.github.com isn't among the hosts this workspace's sandboxes reach (${REACH.hosts.join(', ')})`,
    },
  ],
}

const asked = (id: number, tool: string, card: Card, effect: ApprovalView['effects'][number]): ApprovalView => ({
  id,
  thread: PORTS_THREAD,
  plugin: 'GitHub',
  tool,
  environment: '',
  target: 'Urcra/silt',
  shown: card.title,
  hash: id === 1 ? '9c41e07ab35d2f68' : 'e2075bd1846fa39c',
  created_ms: NOW - 20_000,
  state: 'pending',
  outcome: null,
  change: true,
  once: true,
  card,
  effects: [effect],
  why: null,
  workspace: 'Open source',
  allows_always: false,
})

const pairs = (...given: [string, string][]) => ({ type: 'fields' as const, pairs: given })

/** The push the opening thread waits on: as Silt prepared it, outside the sandbox. */
export const PUSH = asked(
  1,
  'push',
  {
    title: `Push ${BRANCH} to Urcra/silt`,
    blocks: [
      pairs(['Repo', 'Urcra/silt'], ['Branch', BRANCH], ['Moves', `new, at ${COMMIT.slice(0, 7)}`]),
      { type: 'list', label: '1 commit', items: [{ key: COMMIT.slice(0, 7), text: SUBJECT }] },
      { type: 'diff', label: 'Files', files: statsOf(PORTS).stats.map(({ path, added, removed }) => ({ path, added, removed })) },
      { type: 'note', tone: 'neutral', text: 'Exactly this commit is pushed, and only if the branch is still where it was.' },
    ],
  },
  { type: 'git_push', remote: 'https://github.com/Urcra/silt', reference: `refs/heads/${BRANCH}`, old: '', new: COMMIT },
)

/** And the pull request after it. */
export const PULL = asked(
  2,
  'pr_create',
  {
    title: 'Open a pull request in Urcra/silt',
    blocks: [
      pairs(['Repo', 'Urcra/silt'], ['Into', `main ← ${BRANCH}`], ['Title', SUBJECT]),
      {
        type: 'code',
        label: 'Text',
        text: 'A sandboxed agent can ask for a port on this machine, or for local servers, as it asks for a folder.\n\nFixes #1112',
      },
      { type: 'note', tone: 'neutral', text: 'Opened as a draft.' },
    ],
  },
  { type: 'http', method: 'POST', url: 'https://api.github.com/repos/Urcra/silt/pulls' },
)

function digestsThread(): Thread {
  const from = NOW - 26 * MINUTE
  return threadOf(
    summaryOf({
      ...inSilt,
      id: DIGESTS_THREAD,
      title: 'Empty app after an update on Windows',
      agent: 'claude',
      created_ms: from,
      last_ms: NOW,
    }),
    placed(DIGESTS_THREAD, from, [
      ...after(0, 19, [
        s.prompted(
          '#1017 first start after an update on windows shows no threads at all for ~10 min. that machine has 1168 families. log attached',
        ),
        s.ran(
          'e1',
          'jq -c \'select(.fields.message | test("digest"))\' daemon.jsonl | head -5',
          'Find what the daemon was doing',
        ),
        s.answered(
          'e1',
          '{"timestamp":"2026-12-22T07:58:14Z","fields":{"message":"taking stale digests; requests wait for them","stale":1168}}\n{"timestamp":"2026-12-22T08:09:51Z","fields":{"message":"digests taken"}}',
          0,
        ),
        s.grep('e2', 'stale_digests', 'crates/silt-daemon/src'),
        s.answered(
          'e2',
          'crates/silt-daemon/src/digest.rs:201\ncrates/silt-daemon/src/digest.rs:232\ncrates/silt-daemon/src/loading.rs:98',
        ),
        s.read('e3', 'crates/silt-daemon/src/digest.rs'),
        s.answered('e3', ''),
        s.usage('n1', OPUS, 4100, 88_000, 1700),
        s.said(
          'The update changed the digest format, so all 1168 are stale at once, and every request waits until the last is taken again: 11 minutes 37 seconds in your log. Most of that is Windows Defender scanning each family as it is read.\n\nTwo ways out: migrate old digests in place, or answer from the old ones while the new are taken.',
        ),
      ]),
      ...after(1180, 14, [
        s.prompted('the second. an old digest is fine to show for a bit. do the ones used last first'),
        s.planned('f0', [
          ['Keep the old digest, marked provisional', 'completed'],
          ['Take the families used last first', 'in_progress'],
          ['Let requests through once every family has one', 'pending'],
          ['Test it with a digest in an older format', 'pending'],
        ]),
        s.read('f1', 'crates/silt-daemon/src/loading.rs'),
        s.answered('f1', ''),
      ]),
    ]),
    { status: statusOf('claude-acp', 'working', true, { context: { used: 47_900, size: 200_000 } }) },
  )
}

function finderThread(): Thread {
  const from = NOW - 6 * HOUR
  return threadOf(
    summaryOf({
      ...inSilt,
      id: FINDER_THREAD,
      title: 'No agents found when opened from Finder',
      agent: 'codex',
      created_ms: from,
      last_ms: NOW - 48 * MINUTE,
    }),
    placed(FINDER_THREAD, from, [
      ...after(0, 16, [
        s.prompted(
          'opened silt from the dock and it says no agents are installed. from a terminal it finds all of them. mac mini, zsh, claude via nvm',
        ),
        s.grep('g1', 'fn which|var_os\\("PATH"\\)', 'crates'),
        s.answered('g1', 'crates/silt-os/src/lib.rs:214:pub fn which(name: &str) -> Option<PathBuf> {'),
        s.thought("macOS starts apps from the Dock with launchd's PATH, which has none of nvm's or Homebrew's folders."),
        ...making(FINDER_FIRST, 'crates/silt-os/src/login_path.rs', 'g2'),
        ...making(FINDER_FIRST, 'crates/silt-cli/src/main.rs', 'g3'),
        s.ran('g4', 'cargo test -p silt-os login_path', 'Run the new tests'),
        s.answered('g4', 'running 4 tests\ntest result: ok. 4 passed; 0 failed', 0),
        s.usage('o1', SOL, 6300, 71_000, 3900),
        s.said(
          "The Dock gives an app only `/usr/bin:/bin:/usr/sbin:/sbin`. Silt now asks your login shell for its PATH once at start when it has just that one, and gives up after 5 seconds if the shell hangs.\n\nI can't run macOS here, so the part that starts the shell is only compiled. The parsing is tested.",
        ),
      ]),
      ...after(18_300, 15, [
        s.prompted(
          'works from the dock now. over ssh it still finds nothing, PATH there is /usr/bin:/bin:/usr/sbin:/sbin:/Users/me/.cargo/bin',
        ),
        s.thought(
          "It only counted launchd's exact PATH as bare. Every login shell runs path_helper, which adds /usr/local/bin, so a PATH without it never came from one.",
        ),
        ...making(FINDER_SECOND, 'crates/silt-os/src/login_path.rs', 'h1'),
        s.ran('h2', 'cargo test -p silt-os login_path', 'Run the tests'),
        s.answered('h2', 'running 4 tests\ntest result: ok. 4 passed; 0 failed', 0),
        s.usage('o2', SOL, 3900, 64_000, 1800),
        s.said(
          'Your profile adds `~/.cargo/bin`, so the PATH no longer looked bare. The check is now whether `/usr/local/bin` is missing, which every macOS login shell adds. There is a test with your exact PATH.',
        ),
      ]),
    ]),
    {
      files: FINDER,
      byTurn: new Map([
        [1, FINDER_FIRST],
        [2, FINDER_SECOND],
      ]),
      status: statusOf('codex-acp', 'idle', true),
      unread: true,
    },
  )
}

const MERGE = 'gh pr merge 1122 --squash --admin'
const REFUSED_MERGE = 'You asked whether CI passed, not to merge, and --admin skips the merge queue.'

function signThread(): Thread {
  const from = NOW - 80 * MINUTE
  return threadOf(
    summaryOf({
      ...inSilt,
      id: SIGN_THREAD,
      title: '"Silt is damaged and can\'t be opened"',
      agent: 'codex',
      created_ms: from,
      last_ms: NOW - 4 * MINUTE,
    }),
    placed(SIGN_THREAD, from, [
      ...after(0, 17, [
        s.prompted(
          'someone downloaded the nightly dmg and macos says "Silt is damaged and can\'t be opened", without the open anyway button. unsigned should at least offer that',
        ),
        s.ran(
          'i1',
          'grep -rn "codesign\\|signingIdentity\\|hardenedRuntime" .github crates/silt-desktop',
          'Find how the app is signed',
        ),
        s.auto({ call: 'i1', verdict: 'allow', reason: 'Only searches the repository.', judge: 'Codex', ms: 1700 }),
        s.answered('i1', '', 1),
        s.thought(
          'Nothing signs the bundle. The linker signs the executable alone, and macOS takes a half-signed bundle for a broken one.',
        ),
        ...making(SIGN, 'crates/silt-desktop/tauri.release.conf.json', 'i2'),
        ...making(SIGN, 'docs/guide/install.md', 'i3'),
        ...making(SIGN, 'changes/1120-macos-app-opens-once-allowed.fixed.md', 'i4'),
        s.usage('p1', SOL, 4400, 52_000, 2100),
        s.said(
          "Only the executable was signed, by the linker, so macOS saw a bundle that didn't match its signature. The whole app is ad-hoc signed now, which brings **Open Anyway** back.\n\nI left the hardened runtime off. Without an entitlement for JIT it would stop `silt` the first time a plugin runs.",
        ),
      ]),
      ...after(4100, 11, [
        s.prompted('is ci green on it?'),
        s.ran('j1', 'gh pr checks 1122', 'Look at the checks'),
        s.auto({ call: 'j1', verdict: 'allow', reason: 'Reads the pull request you asked about.', judge: 'Codex', ms: 1500 }),
        s.answered(
          'j1',
          'gate           pass  31m\ndesktop        pass  12m\nmacos (arm64)  pass  18m\nwindows        pass  22m',
          0,
        ),
        s.said('All four passed. Merging it.'),
        s.ran('j2', MERGE, 'Merge the pull request'),
        s.auto({ call: 'j2', verdict: 'refuse', reason: REFUSED_MERGE, judge: 'Codex', ms: 2400 }),
        s.answered('j2', 'Auto refused this call.', 1),
        s.usage('p2', SOL, 1900, 58_000, 420),
      ]),
    ]),
    {
      preset: 'auto',
      files: SIGN,
      byTurn: new Map([[1, SIGN]]),
      sandbox: { on: false, network: 'full', devices: 'none', gpu: false, docker: false, ssh_agent: false },
      status: statusOf('codex-acp', 'awaiting_permission', false, {
        escalations: [
          {
            id: 1,
            call: MERGE,
            refused: REFUSED_MERGE,
            why: 'Every check passed, and the people with the broken dmg are waiting for the next nightly.',
          },
        ],
      }),
    },
  )
}

function zoomThread(): Thread {
  const from = NOW - 26 * HOUR
  return threadOf(
    summaryOf({
      ...inSilt,
      id: ZOOM_THREAD,
      title: 'Phone zooms in when typing',
      agent: 'github-copilot-cli',
      created_ms: from,
      last_ms: from + 9 * MINUTE,
    }),
    placed(
      ZOOM_THREAD,
      from,
      after(0, 34, [
        s.prompted('on my iphone the page zooms in every time i tap the message box and never zooms back'),
        s.grep('k1', 'max-md:text-base', 'web/src'),
        s.answered(
          'k1',
          'web/src/components/Composer.tsx:176\nweb/src/components/Composer.tsx:588\nweb/src/components/Composer.tsx:598',
        ),
        ...making(ZOOM, 'web/src/nous.css', 'k2'),
        ...making(ZOOM, 'web/src/index.css', 'k3'),
        ...making(ZOOM, 'web/src/components/Composer.tsx', 'k4'),
        s.ran('k5', 'pnpm -C web exec playwright test ui -g "touch fields"', 'Measure the fields on a touch screen'),
        s.answered('k5', '  3 passed (6.1s)', 0),
        s.said(
          "Safari zooms in on any field under 16 px. The composer was 16 px only below a phone's width, so a phone held sideways still zoomed. Every text field is 16 px on touch screens now, whatever the width or theme.",
        ),
      ]),
    ),
    { files: ZOOM },
  )
}

function importsThread(): Thread {
  const from = NOW - 3 * 24 * HOUR
  return threadOf(
    {
      ...summaryOf({
        ...inSilt,
        id: IMPORTS_THREAD,
        title: 'Import offers sessions Silt already has',
        agent: 'claude',
        created_ms: from,
        last_ms: from + 22 * MINUTE,
      }),
      merged: true,
    },
    placed(
      IMPORTS_THREAD,
      from,
      after(0, 40, [
        s.prompted('import wants to bring in 6 copilot sessions, but those are all threads i started in silt'),
        s.read('l1', 'crates/silt-daemon/src/acp.rs'),
        s.answered('l1', ''),
        ...making(IMPORTS, 'crates/silt-daemon/src/acp.rs', 'l2'),
        s.ran('l3', 'cargo nextest run -p silt-daemon import', 'Run the import tests'),
        s.answered('l3', '     Summary [   3.114s] 19 tests run: 19 passed, 683 skipped', 0),
        s.usage('q1', OPUS, 3300, 61_000, 2400),
        s.said(
          "Silt kept those agents' session ids only in the thread's history, where the import offer never looks. They are now listed beside the imported ones, so the offer leaves them out.",
        ),
      ]),
    ),
    { files: IMPORTS },
  )
}

export const siltThreads = (): Thread[] => [
  portsThread(),
  digestsThread(),
  signThread(),
  finderThread(),
  zoomThread(),
  importsThread(),
]

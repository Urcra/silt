// What the demo's agents do when someone answers or prompts them: the same events a real turn sends, from a script.

import type { ApprovalView, EscalationAsked, PermissionAsked, Preset } from '../src/api.generated'
import type { Files } from './diff'
import { DIGESTS, making, under } from './patches'
import * as s from './script'
import { PULL, PUSH } from './silt'

export type Step = { wait?: number } & (
  | { draft: s.Draft }
  | { file: string; after: string }
  | { ask: PermissionAsked }
  | { approve: ApprovalView }
  /** Files as they stand from here on, by their patches. */
  | { patch: Files }
  /** What a running command prints before it ends. */
  | { prints: string; text: string }
)

const step = (draft: s.Draft, wait?: number): Step => ({ draft, wait })

const WORKSPACE_PASSED = `running 41 tests
test retry::waits_longer_each_time ... ok
test retry::keeps_to_retry_after ... ok
test retry::gives_up_after_five ... ok
test upload::survives_a_503 ... ok

test result: ok. 41 passed; 0 failed`

const CHECK = 'cargo test --quiet'

const asked = (call: string): PermissionAsked => ({
  id: Date.now(),
  title: CHECK,
  options: [
    ['allow', 'Allow'],
    ['reject', 'Reject'],
  ],
  plan: null,
  tool_call: call,
  unchecked: null,
})

const ENDS = `That was a whole turn, from a script: no model ran here. In Silt your own agent does this on your code, whichever you pick under the prompt box.\n\nTry the shield under the prompt box to see what the agent may reach, or **Settings › Network** to go offline.`

/** The rest of a turn once the person answered what it waited on. */
export function afterPermission({ title, tool_call }: PermissionAsked, allowed: boolean): Step[] {
  const call = tool_call ?? ''
  if (!allowed)
    return [
      step(s.answered(call, 'The person refused this command.', 1), 200),
      step(s.said("Understood, I won't run it. The change is in your checkout, and I haven't checked it with the tests.")),
    ]
  if (title === CHECK) return [step(s.answered(call, 'test result: ok. 41 passed; 0 failed', 0), 1800), step(s.said(ENDS))]
  return [
    step(s.answered(call, WORKSPACE_PASSED, 0), 2400),
    step(s.usage('m4', 'claude-opus-5-5', 1200, 21_000, 260), 100),
    step(
      s.said(
        "All 41 tests pass, with both of Codex's points fixed:\n\n- Each client waits a random time under the ceiling, so they no longer come back together\n- A `Retry-After` from the server wins, up to 30 seconds\n\nThe changes are beside this conversation. Comment on any line and choose **Finish review**, and I'll pick that up.",
      ),
    ),
  ]
}

/** The rest of the opening thread, once the person decided on the push, then on the pull request. */
export function afterApproval(tool: string, allowed: boolean): Step[] {
  const pushing = tool === PUSH.tool
  if (!allowed)
    return [
      step(s.answered(pushing ? 'd3' : 'd4', 'The person refused this.', 1), 300),
      step(
        s.said(
          pushing
            ? 'Not pushed. The commit is on `feat/sandbox-ports-by-request` in your checkout, for when you want it out.'
            : 'The branch is pushed, without a pull request.',
        ),
      ),
    ]
  if (pushing) {
    const call = {
      id: 'd4',
      name: 'mcp__silt__github_pr_create',
      kind: 'other' as const,
      subject: 'a draft in Urcra/silt',
      input: { repo: 'Urcra/silt', into: 'main', draft: true },
    }
    return [
      step(s.answered('d3', 'Pushed feat/sandbox-ports-by-request, new.', 0), 1600),
      step(s.called(call), 900),
      { approve: PULL, wait: 300 },
    ]
  }
  return [
    step(s.answered('d4', 'Opened https://github.com/Urcra/silt/pull/1115 as a draft.', 0), 1500),
    step(s.usage('m6', 'claude-opus-5-5', 900, 41_000, 260), 100),
    step(
      s.said(
        'The draft is up: [Urcra/silt#1115](https://github.com/Urcra/silt/pull/1115). CI starts once you mark it ready.\n\nOne thing to look at in review: the list of well-known services in `crates/silt-daemon/src/folders.rs`. I left out 8080, as dev servers use it more than anything else.',
      ),
    ),
  ]
}

/** What the agent still at work does while the person looks around. */
export function digestsGoOn(): Step[] {
  const edit = (path: string, id: string, wait: number): Step[] => {
    const [call, result] = making(DIGESTS, path, id)
    return [step(call, wait), { patch: under(DIGESTS, path), wait: 300 }, step(result, 200)]
  }
  const test = 'cargo nextest run -p silt-daemon digest memory'
  return [
    step(s.thought('**Provisional digests answer reads only.** Anything that writes still needs the family loaded.'), 4000),
    ...edit('crates/silt-daemon/src/digest.rs', 'f2', 5000),
    ...edit('crates/silt-daemon/src/loading.rs', 'f3', 7000),
    ...edit('crates/silt-daemon/src/memory.rs', 'f4', 8000),
    step(s.ran('f5', test, 'Run the digest and memory tests'), 5000),
    { prints: 'f5', text: BUILDING, wait: 1500 },
    step(
      s.answered(
        'f5',
        `${BUILDING}        FAIL [   0.388s] silt-daemon memory::tests::a_stale_digest_answers_until_its_taken_again\n     Summary [   9.846s] 58 tests run: 57 passed, 1 failed, 644 skipped`,
        100,
      ),
      6000,
    ),
    step(s.thought('**Search skips provisional families.** It checks that a digest is current, which these never are.'), 3500),
    ...edit('crates/silt-daemon/src/search.rs', 'f6', 5000),
    step(s.ran('f7', test, 'Run them again'), 4000),
    { prints: 'f7', text: BUILDING, wait: 1500 },
    step(s.answered('f7', `${BUILDING}     Summary [   9.512s] 58 tests run: 58 passed, 644 skipped`, 0), 7000),
    step(s.usage('n2', 'claude-opus-5-5', 5200, 132_000, 4800), 100),
    step(
      s.said(
        "The app now shows every thread straight away after an update, from the old digests, while the new ones are taken in the background. The families you used last go first, so what you're working on is current within seconds.\n\nOnly a family that never had a digest still holds requests up. Search had to learn about the old ones too, which a test caught.\n\nI can't time it on Windows from here. The log line now says how many families had none, so the next start there will tell.",
      ),
      1500,
    ),
  ]
}

const BUILDING =
  '   Compiling silt-daemon v0.0.1 (crates/silt-daemon)\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 41.20s\n    Starting 58 tests across 1 binary (644 tests skipped)\n'

/** What the agent does once the person said whether a call Auto refused may go through. */
export function afterEscalation({ call }: EscalationAsked, allowed: boolean): Step[] {
  if (!allowed) return [step(s.said('Leaving it open, then. All four checks are green, whenever you want to merge.'))]
  return [
    step(s.auto({ call: `${call}-again`, verdict: 'granted', reason: 'You allowed it once.', judge: null, ms: null }), 200),
    step(s.ran(`${call}-again`, call, 'Merge the pull request'), 100),
    step(s.answered(`${call}-again`, '✓ Squashed and merged pull request Urcra/silt#1122', 0), 1500),
    step(s.said("Merged, as you allowed. Tonight's nightly will have it, and the next merge asks you again.")),
  ]
}

/** An answer where there is no code to change. */
export const talkFor = (agent: string): Step[] => [
  step(
    s.said(
      `This demo has no model behind it, so ${agent} can't answer that here. In Silt you would get its reply in this place, and could go on from it, fork it, or hand it to another agent.\n\nTo see an agent change code, start a thread in **silt**.`,
    ),
    700,
  ),
]

/** A turn for whatever someone typed, saying plainly that no model reads it. */
export function turnFor(prompt: string, preset: Preset, agent: string, id: string): Step[] {
  const note = `# What you asked for\n\n${prompt.trim()}\n`
  const command = step(s.ran(`${id}-3`, CHECK, 'Check that nothing broke'), 500)
  const begin = [
    step(s.thought('**Reading the project first.** Then the smallest change that does it.'), 600),
    step(s.read(`${id}-1`, 'README.md'), 300),
    step(s.answered(`${id}-1`, ''), 500),
    step(
      s.said(
        `This demo has no model behind it, so I can't really work on that. Here is what a turn with ${agent} looks like: I'll note what you asked for in a file, then check the project.`,
      ),
      400,
    ),
  ]
  // Plan writes nothing, as in Silt.
  if (preset === 'plan')
    return [...begin, step(s.said('On **Plan** I only read. Pick **Ask before commands** to see me change a file.'))]
  const edit: Step[] = [
    step(s.wrote(`${id}-2`, 'NOTES.md', note), 700),
    { file: 'NOTES.md', after: note, wait: 200 },
    step(s.answered(`${id}-2`, 'File created successfully at: NOTES.md'), 100),
    command,
  ]
  if (preset === 'full_access') return [...begin, ...edit, ...afterPermission(asked(`${id}-3`), true)]
  if (preset === 'auto') {
    const verdict = s.auto({ call: `${id}-3`, verdict: 'allow', reason: 'Runs the tests you have.', judge: agent, ms: 1800 })
    return [...begin, ...edit, step(verdict, 1500), ...afterPermission(asked(`${id}-3`), true)]
  }
  return [...begin, ...edit, { ask: asked(`${id}-3`), wait: 200 }]
}

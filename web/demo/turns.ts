// What the demo's agents do when someone answers or prompts them: the same events a real turn sends, from a script.

import type { EscalationAsked, PermissionAsked, Preset } from '../src/api.generated'
import * as s from './script'

export type Step = { wait?: number } & ({ draft: s.Draft } | { file: string; after: string } | { ask: PermissionAsked })

const step = (draft: s.Draft, wait?: number): Step => ({ draft, wait })

const WORKSPACE_PASSED = `running 41 tests
test retry::waits_longer_each_time ... ok
test retry::keeps_to_retry_after ... ok
test retry::gives_up_after_five ... ok
test upload::survives_a_503 ... ok

test result: ok. 41 passed; 0 failed`

const CHECK = 'cargo test --quiet'
export const PUSH = 'git push origin HEAD:main'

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

/** The rest of the opening thread, once the person decided on the port its agent asked for. */
export function afterPort(call: string, allowed: boolean): Step[] {
  if (!allowed)
    return [
      step(s.answered(call, 'The person refused this.', 1), 300),
      step(
        s.said(
          "Then I'll leave the test out. The log is clear enough: hold at most 4 connections, or move the backup. Nothing outside this checkout was touched.",
        ),
      ),
    ]
  const test = 'cargo test --test nightly_backup'
  return [
    step(
      s.answered(call, "localhost:5432 is granted. End your turn now: you're restarted with it, and your session goes on.", 0),
      300,
    ),
    step(s.wrote('g6', 'tests/nightly_backup.rs', BACKUP_TEST), 1200),
    { file: 'tests/nightly_backup.rs', after: BACKUP_TEST, wait: 100 },
    step(s.answered('g6', 'File created successfully at: tests/nightly_backup.rs'), 100),
    step(s.ran('g7', test, 'Run the repro'), 500),
    step(
      s.answered(
        'g7',
        'test uploads_survive_the_backup ... FAILED\n    no connection left\n\ntest result: FAILED. 0 passed; 1 failed',
        101,
      ),
      1800,
    ),
    step(
      s.said(
        'That proves it: with 5 connections the same 503 shows up here. The fix is to hold at most 4 connections during a backup.\n\nAll of this ran in the sandbox, with one port you opened. **Details** lists what the gateway refused.',
      ),
    ),
  ]
}

const BACKUP_TEST = `use ferry::Pool;

/// The nightly backup leaves the database 5 connections.
#[tokio::test]
async fn uploads_survive_the_backup() {
    let pool = Pool::connect("postgres://localhost:5432/ferry_test").await.unwrap();
    pool.limit_to(5).await.unwrap();
    pool.upload_parts(16).await.expect("every part has its connection");
}
`

/** What the agent does once the person said whether a call Auto refused may go through. */
export function afterEscalation({ call }: EscalationAsked, allowed: boolean): Step[] {
  if (!allowed) return [step(s.said("Then I'll leave it. The upgrade stays in your checkout, for you to review and push."))]
  return [
    step(s.auto({ call: `${call}-again`, verdict: 'granted', reason: 'You allowed it once.', judge: null, ms: null }), 200),
    step(s.ran(`${call}-again`, PUSH, 'Push the upgrade'), 100),
    step(s.answered(`${call}-again`, 'To github.com:skerry/ferry\n   4be392f..a81c07d  HEAD -> main', 0), 1500),
    step(s.said('Pushed to `main`, as you allowed. The next push asks you again.')),
  ]
}

/** An answer where there is no code to change. */
export const talkFor = (agent: string): Step[] => [
  step(
    s.said(
      `This demo has no model behind it, so ${agent} can't answer that here. In Silt you would get its reply in this place, and could go on from it, fork it, or hand it to another agent.\n\nTo see an agent change code, start a thread in **ferry**.`,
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
    step(s.answered(`${id}-1`, '# ferry\n\nUploads large files in parts, and picks up where it stopped.'), 500),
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

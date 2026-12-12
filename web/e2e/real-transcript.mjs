// Claude Code session lines for real.spec.ts's live thread: each round a prompt, a tool call with a long result,
// and a reply, as perf.spec.ts writes them. `node real-transcript.mjs <cwd> <session> <rounds>` prints that many.
import { pathToFileURL } from 'node:url'

const RESULT = 'x'.repeat(15_000)

/** Round `round`'s four lines, as JSON lines. */
export function round(cwd, session, round) {
  const tool = `toolu_live_${round}`
  const line = (type, message) => JSON.stringify({ type, sessionId: session, cwd, message })
  return [
    line('user', { role: 'user', content: `prompt ${round}: look at the module` }),
    line('assistant', {
      role: 'assistant',
      content: [{ type: 'tool_use', id: tool, name: 'Read', input: { file_path: `src/f${round}.rs` } }],
    }),
    line('user', { role: 'user', content: [{ type: 'tool_result', tool_use_id: tool, content: RESULT }] }),
    line('assistant', { role: 'assistant', content: [{ type: 'text', text: `reply ${round}: changed it` }] }),
  ]
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const [cwd, session, rounds] = process.argv.slice(2)
  for (let at = 0; at < Number(rounds); at++) process.stdout.write(round(cwd, session, at).join('\n') + '\n')
}

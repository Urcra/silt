import type { AutoView, HistoryEntry, UsageView } from '../src/api.generated'

/** An entry before it has its place in a thread's history. */
export type Draft = Omit<HistoryEntry, 'index' | 'thread' | 'time_ms'>

const BLANK: Draft = {
  origin: 'own',
  kind: 'assistant',
  text: '',
  rewound: false,
  tool: null,
  outcome: null,
  image: null,
  artifact: null,
  usage: null,
  plan: null,
  side: null,
  task: null,
  auto: null,
  cut: null,
}

export const entry = (kind: string, text: string, rest: Partial<Draft> = {}): Draft => ({ ...BLANK, kind, text, ...rest })
export const said = (text: string) => entry('assistant', text)
export const prompted = (text: string) => entry('user', text)
export const thought = (text: string) => entry('thinking', text)
export const auto = (view: AutoView) => entry('auto', '', { auto: view })

/** What one of the agent's messages cost, which Silt counts alike for every agent. */
export function usage(message: string, model: string, input: number, cacheRead: number, output: number, local = false): Draft {
  const view: UsageView = { message, model, input, cache_read: cacheRead, cache_write: Math.round(input / 2), output, local }
  return entry('usage', '', { usage: view })
}

/** The turn's plan, as the agent keeps it. */
export const planned = (id: string, steps: [string, 'completed' | 'in_progress' | 'pending'][]): Draft => ({
  ...called({ id, name: 'TodoWrite', kind: 'other', subject: '', input: {} }),
  plan: steps.map(([text, status]) => ({ text, status })),
})

/** A question with choices, and what the person picked. */
export function questioned(
  id: string,
  header: string,
  question: string,
  options: [string, string][],
  picked: string,
): [Draft, Draft] {
  const view = { header, question, multi_select: false, options: options.map(([label, description]) => ({ label, description })) }
  return [
    entry('tool_call', `AskUserQuestion ${JSON.stringify({ questions: [view] })}`, {
      tool: { id, name: 'AskUserQuestion', kind: 'question', subject: question, detail: null, subagent: null, questions: [view] },
    }),
    entry('tool_result', picked, {
      outcome: { call: id, failed: false, exit_code: null, answers: [{ question, answer: picked }] },
    }),
  ]
}

/** A subagent's run: the call, its own entries, and its report. */
export function delegated(id: string, title: string, prompt: string, own: Draft[], report: string): Draft[] {
  const side = `agent-${id}`
  const news = (status: string) =>
    entry('task', '', { task: { id: side, call: id, kind: 'subagent', status, side, summary: null } })
  return [
    entry('tool_call', `Agent ${JSON.stringify({ description: title, prompt })}`, {
      tool: { id, name: 'Agent', kind: 'subagent', subject: title, detail: null, subagent: 'Explore', questions: [] },
    }),
    news('running'),
    ...[prompted(prompt), ...own, said(report)].map((draft) => ({ ...draft, side })),
    answered(id, report),
    news('completed'),
  ]
}

interface Call {
  id: string
  name: string
  kind: 'read' | 'search' | 'edit' | 'execute' | 'other'
  subject: string
  detail?: string
  input: Record<string, unknown>
}

export function called({ id, name, kind, subject, detail, input }: Call): Draft {
  return entry('tool_call', `${name} ${JSON.stringify(input)}`, {
    tool: { id, name, kind, subject, detail: detail ?? null, subagent: null, questions: [] },
  })
}

export const answered = (call: string, text: string, exit: number | null = null): Draft =>
  entry('tool_result', text, { outcome: { call, failed: exit !== null && exit !== 0, exit_code: exit, answers: [] } })

export const read = (id: string, path: string) =>
  called({ id, name: 'Read', kind: 'read', subject: path, input: { file_path: path } })
export const grep = (id: string, pattern: string, path: string) =>
  called({ id, name: 'Grep', kind: 'search', subject: pattern, input: { pattern, path } })
export const ran = (id: string, command: string, description: string) =>
  called({ id, name: 'Bash', kind: 'execute', subject: command, detail: description, input: { command, description } })
export const wrote = (id: string, path: string, content: string) =>
  called({ id, name: 'Write', kind: 'edit', subject: path, input: { file_path: path, content } })
export const edited = (id: string, path: string, before: string, after: string) =>
  called({ id, name: 'Edit', kind: 'edit', subject: path, input: { file_path: path, old_string: before, new_string: after } })

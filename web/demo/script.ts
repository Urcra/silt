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

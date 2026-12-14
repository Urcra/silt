// Agents' calls to vendors' clouds (ADR 0217): which call of a thread made which, and how each stands.
import { useQuery } from '@tanstack/react-query'
import { api } from './api'
import type { CloudCallView, HistoryEntry } from './api.generated'
import { cloudOfCall } from './askCall'
import { keys } from './query'

type Tone = 'ok' | 'danger' | 'neutral' | 'accent' | 'warn'

/** Every cloud call on this machine, kept fresh by the bus. */
export function useCloudCalls(): CloudCallView[] {
  const calls = useQuery({
    queryKey: keys.cloudCalls,
    queryFn: api.cloudCalls,
  })
  return calls.data ?? []
}

/** The cloud call a call of `thread`'s made: the one with its text, made as the call was. */
export function cloudCallFor(calls: CloudCallView[], thread: string, call: HistoryEntry): CloudCallView | undefined {
  const called = cloudOfCall(call)
  if (!called) return undefined
  const kind = called.tool === 'silt_cloud' ? 'start' : 'send'
  const text = called.text.trim()
  const candidates = calls.filter((made) => made.caller === thread && made.kind === kind && made.text === text)
  return candidates.find((made) => made.asked_ms >= call.time_ms - 5_000) ?? candidates.at(-1)
}

/** How a call stands, as its tag says it. */
export function cloudState(call: CloudCallView): { label: string; tone: Tone } {
  switch (call.state) {
    case 'asking':
      return { label: 'asks you', tone: 'warn' }
    case 'starting':
      return {
        label: call.kind === 'start' ? 'starting' : 'sending',
        tone: 'accent',
      }
    case 'running':
      return {
        label: call.kind === 'start' ? 'running' : 'sent',
        tone: 'accent',
      }
    case 'ended':
      return { label: 'turn ended', tone: 'ok' }
    case 'refused':
      return {
        label: call.approval || call.answered_ms ? 'refused' : 'not allowed',
        tone: 'neutral',
      }
    case 'failed':
      return {
        label: call.usage_limit ? 'usage limit' : 'failed',
        tone: 'danger',
      }
  }
}

// Which calls ask another agent (ADR 0120), read from the call alone.
import type { HistoryEntry } from './api.generated'

/** Silt's own tool a call or a permission names: `silt_ask`, `mcp__silt__silt_ask`, `silt_ask (silt MCP Server)`, `silt: silt_ask`. */
export function siltTool(title: string | null | undefined): string | null {
  const words = title?.trim().split(/\s+/) ?? []
  const word = words[0] === 'silt:' ? words[1] : words[0]
  const name = word?.split('__').pop()
  return name?.startsWith('silt_') ? name : null
}

/** What a `silt_ask` call asked: its input, read from the call. */
export type AskCall = { prompt: string; agent?: string; to?: string; title?: string; model?: string; mode?: string }

export function askOfCall(call: HistoryEntry): AskCall | null {
  if (siltTool(call.tool?.name ?? call.text) !== 'silt_ask') return null
  const at = call.text.indexOf(' {')
  if (at < 0) return null
  try {
    const input = JSON.parse(call.text.slice(at + 1)) as Partial<AskCall>
    return typeof input.prompt === 'string' ? (input as AskCall) : null
  } catch {
    return null
  }
}

/** What a `silt_cloud` or `silt_cloud_send` call asked (ADR 0217): its input, read from the call. */
export type CloudCall = {
  tool: 'silt_cloud' | 'silt_cloud_send'
  text: string
  agent?: string
  title?: string
  to?: string
}

export function cloudOfCall(call: HistoryEntry): CloudCall | null {
  const tool = siltTool(call.tool?.name ?? call.text)
  if (tool !== 'silt_cloud' && tool !== 'silt_cloud_send') return null
  const at = call.text.indexOf(' {')
  if (at < 0) return null
  try {
    const input = JSON.parse(call.text.slice(at + 1)) as {
      task?: unknown
      text?: unknown
      agent?: unknown
      title?: unknown
      to?: unknown
    }
    const text = tool === 'silt_cloud' ? input.task : input.text
    if (typeof text !== 'string') return null
    const said = (value: unknown) => (typeof value === 'string' ? value : undefined)
    return {
      tool,
      text,
      agent: said(input.agent),
      title: said(input.title),
      to: said(input.to),
    }
  } catch {
    return null
  }
}

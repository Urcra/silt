// What Add a server reads from a URL or a command line before Silt asks the server (ADR 0224).

import type { McpServer } from './api'

/** Silt's own servers' names in an agent's configuration. */
export const RESERVED = ['silt', 'computer']
/** Programs that run a server's package rather than being it, passed over when naming one. */
const RUNNERS = new Set(['npx', 'uvx', 'bunx', 'pnpm', 'dlx', 'yarn', 'node', 'deno', 'run', 'uv', 'pipx', 'python', 'python3'])

/** Whether every agent CLI takes `name` for a server, as the daemon checks it. */
export function agentNameOk(name: string): boolean {
  return /^[A-Za-z0-9_-]{1,64}$/.test(name) && !RESERVED.includes(name)
}

export function isRemote(target: string): boolean {
  return /^https?:\/\//i.test(target.trim())
}

/** A command line's words, a quoted one kept whole. */
export function words(line: string): string[] {
  return [...line.matchAll(/"([^"]*)"|'([^']*)'|(\S+)/g)].map((match) => match[1] ?? match[2] ?? match[3] ?? '')
}

/** Where a server is: its URL, or its command line. */
export function targetOf(server: McpServer): string {
  if (server.url) return server.url
  return [server.command ?? '', ...server.args].map((word) => (/\s/.test(word) ? `"${word}"` : word)).join(' ')
}

export function hostOf(url: string): string {
  try {
    return new URL(url).host
  } catch {
    return url
  }
}

/** `text` as a name agents take. */
export function asName(text: string): string {
  return text
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, '-')
    .replace(/^-+|-+$/g, '')
    .slice(0, 64)
}

/** A name to offer for `target` before the server's asked: its host's own label, or its package. */
export function guessName(target: string): string {
  const text = target.trim()
  if (!text) return ''
  if (isRemote(text)) {
    const labels = hostOf(text).split(':')[0]!.split('.')
    return asName(labels.length > 1 ? labels[labels.length - 2]! : labels[0]!)
  }
  const word = words(text).find((each) => !each.startsWith('-') && !RUNNERS.has(each.toLowerCase())) ?? ''
  const file = word.startsWith('@') ? word : (word.split(/[\\/]/).pop() ?? '')
  const [, scope = '', base = ''] = /^(?:@([^/]+)\/)?([^@]*)/.exec(file) ?? []
  const bare = base
    .replace(/\.(exe|cmd|js|py)$/i, '')
    .replace(/^(mcp[-_]server|mcp|server)[-_]|[-_](mcp|server|mcp[-_]server)$/gi, '')
  return asName(['', 'mcp', 'server'].includes(bare.toLowerCase()) ? scope : bare)
}

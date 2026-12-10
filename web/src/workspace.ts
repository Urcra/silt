// Which workspace this tab looks at: one of this machine's workspaces
// (ADR 0065), or in the hosted app a server, which is one org (ADR 0032,
// ADR 0172), this machine's own threads, or everything.

import { useSyncExternalStore } from 'react'
import type { ThreadSummary } from './api'

export type Workspace =
  | { kind: 'all' }
  | { kind: 'local' }
  | { kind: 'server'; server: string }
  | { kind: 'workspace'; id: string; server: string | null }

const STORED = 'silt-workspace'
const listeners = new Set<() => void>()
let current: Workspace = stored()

function stored(): Workspace {
  try {
    const text = sessionStorage.getItem(STORED)
    return text ? (JSON.parse(text) as Workspace) : { kind: 'all' }
  } catch {
    return { kind: 'all' }
  }
}

export function setWorkspace(workspace: Workspace) {
  current = workspace
  try {
    sessionStorage.setItem(STORED, JSON.stringify(workspace))
  } catch {
    // Kept for this page only, then.
  }
  for (const listener of listeners) listener()
}

export function useWorkspace(): Workspace {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => current,
  )
}

/** The server what belongs to no thread is asked of: the workspace's, or the default. */
export function askedServer(): string | null {
  return current.kind === 'server' || current.kind === 'workspace' ? current.server : null
}

export function inWorkspace(thread: ThreadSummary, workspace: Workspace): boolean {
  switch (workspace.kind) {
    case 'all':
      return true
    case 'local':
      return thread.local_only || thread.server === null
    case 'server':
      return thread.server === workspace.server
    case 'workspace':
      return thread.workspace === workspace.id
  }
}

/** A workspace as a `<select>` value, and back. */
export function workspaceValue(workspace: Workspace): string {
  if (workspace.kind === 'workspace') return `workspace\n${workspace.id}\n${workspace.server ?? ''}`
  return workspace.kind === 'server' ? `server\n${workspace.server}` : workspace.kind
}

export function workspaceOf(value: string): Workspace {
  const [kind, server, third] = value.split('\n')
  if (kind === 'workspace' && server) return { kind: 'workspace', id: server, server: third || null }
  if (kind === 'server' && server) return { kind: 'server', server }
  return kind === 'local' ? { kind: 'local' } : { kind: 'all' }
}

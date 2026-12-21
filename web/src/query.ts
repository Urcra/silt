import { QueryClient } from '@tanstack/react-query'
import type { DiffSpec, Hidden } from './api'

/**
 * The keys whose queries the event bus fetches again when they change (`bus.ts`, ADR 0021), and a hosted page every
 * few seconds. Read again on each view that mounts them, a switch of thread sent dozens of requests for what no
 * event said had changed (#682).
 */
const KEPT_BY_EVENTS = new Set([
  'threads',
  'thread',
  'projects',
  'inbox',
  'mrs',
  'agents',
  'asks',
  'cloud-calls',
  'approvals',
  'mcp-proposals',
  'graph',
  'status',
  'plugins',
  'mcp-servers',
  'large-scans',
])

export const queryClient = new QueryClient({
  defaultOptions: {
    // The daemon is local: a failure is worth showing, not retrying, and
    // changes arrive over the event bus rather than on window focus.
    queries: {
      retry: false,
      refetchOnWindowFocus: false,
      staleTime: (query) => (KEPT_BY_EVENTS.has(String(query.queryKey[0])) ? Infinity : 0),
    },
  },
})

/** Query keys, nested so that one event invalidates everything under it (ADR 0021). */
export const keys = {
  threads: ['threads'] as const,
  // Under `threads`, so a launch's thread arriving fetches them again.
  cloudLaunches: ['threads', 'cloud'] as const,
  thread: (id: string) => ['thread', id] as const,
  // Not under the thread, whose every event would ask the agent's provider again.
  usage: (agent: string, thread: string | undefined, account?: string) => ['usage', agent, thread ?? '', account ?? ''] as const,
  usageOverview: (params: object) => ['usage-overview', params] as const,
  usagePrices: ['usage-prices'] as const,
  threadUsage: (id: string) => ['thread', id, 'usage'] as const,
  history: (id: string) => ['thread', id, 'history'] as const,
  // Not under the thread: what a blob holds never changes, so a thread event needn't fetch it again.
  artifact: (id: string, blob: string) => ['artifact', id, blob] as const,
  turns: (id: string) => ['thread', id, 'turns'] as const,
  commits: (id: string) => ['thread', id, 'commits'] as const,
  unwritten: (id: string) => ['thread', id, 'unwritten'] as const,
  waiting: (id: string) => ['thread', id, 'waiting'] as const,
  filesBehind: (id: string) => ['thread', id, 'files-behind'] as const,
  handoff: (id: string) => ['thread', id, 'handoff'] as const,
  fileAt: (id: string, path: string, at: string | undefined) => ['thread', id, 'file', path, at ?? 'head'] as const,
  graph: (query: object) => ['graph', query] as const,
  comments: (id: string) => ['thread', id, 'comments'] as const,
  queue: (id: string) => ['thread', id, 'queue'] as const,
  diff: (id: string, options: DiffSpec) => ['thread', id, 'diff', options] as const,
  diffPages: (id: string, spec: DiffSpec) => ['thread', id, 'diff-pages', spec] as const,
  diffStats: (id: string, options: DiffSpec, filter = '', page = 0) =>
    ['thread', id, 'diff-stats', options, filter, page] as const,
  diffFile: (id: string, options: DiffSpec, path: string) => ['thread', id, 'diff-file', options, path] as const,
  diffTurns: (id: string, spec: DiffSpec) => ['thread', id, 'diff-turns', spec] as const,
  // Not under the thread: what a turn changed stays as it was once a later one began, so a thread event needn't fetch
  // it again for each turn shown.
  settledTurnStats: (id: string, options: DiffSpec, filter = '', page = 0) =>
    ['settled-turn', id, 'stats', options, filter, page] as const,
  settledTurnDiff: (id: string, options: DiffSpec) => ['settled-turn', id, 'diff', options] as const,
  threadSeen: (id: string, spec: DiffSpec) => ['thread', id, 'seen', spec] as const,
  mrs: ['mrs'] as const,
  asks: ['asks'] as const,
  cloudCalls: ['cloud-calls'] as const,
  research: ['research'] as const,
  approvals: (thread: string) => ['approvals', thread] as const,
  allApprovals: ['approvals'] as const,
  access: (thread: string) => ['approvals', 'access', thread] as const,
  /** Under approvals, so the bus's word for them refetches it too. */
  hostDesktop: (thread: string) => ['approvals', 'host-desktop', thread] as const,
  /** Agents' proposals of MCP servers in a thread (ADR 0224). */
  mcpProposals: (thread: string) => ['mcp-proposals', thread] as const,
  /** Under plugins, so a server added fetches it again. */
  mcpMissing: (thread: string) => ['plugins', 'mcp-missing', thread] as const,
  sandboxChoice: (thread: string) => ['sandbox-choice', thread] as const,
  computerChoice: (thread: string) => ['computer-choice', thread] as const,
  plugins: ['plugins'] as const,
  // Apart from `plugins`, so a change to one doesn't ask every repository again.
  pluginUpdates: ['pluginUpdates'] as const,
  pluginActivity: (id: string) => ['pluginActivity', id] as const,
  mcpServers: ['mcp-servers'] as const,
  // Apart from `mcp-servers`: listing a server's tools starts it, so a change to the list mustn't start every one.
  mcpTools: (name: string) => ['mcp-tools', name] as const,
  mcpImportable: ['mcp-importable'] as const,
  artifacts: ['artifacts'] as const,
  mr: (id: string) => ['mrs', id] as const,
  mrBrief: (id: string) => ['mrs', id, 'brief'] as const,
  mrShown: (id: string, hidden: Hidden) => ['mrs', id, hidden] as const,
  mrStats: (id: string, hidden: Hidden, filter = '', page = 0) => ['mrs', id, 'stats', hidden, filter, page] as const,
  mrFile: (id: string, hidden: Hidden, path: string) => ['mrs', id, 'file', hidden, path] as const,
  inbox: (all: boolean) => ['inbox', all] as const,
  agents: ['agents'] as const,
  designSystems: ['design-systems'] as const,
  designCatalog: ['design-systems', 'catalog'] as const,
  designSystem: (where: object) => ['design-systems', 'system', where] as const,
  designAsset: (where: object, path: string) => ['design-systems', 'asset', where, path] as const,
  threadDesign: (id: string) => ['thread', id, 'design-system'] as const,
  computer: (id: string) => ['thread', id, 'computer'] as const,
  artifactSettings: ['artifact-settings'] as const,
  memory: ['memory'] as const,
  memorySettings: ['memory-settings'] as const,
  // Under `memory`, so a change refreshes the overview's counts too.
  memoryOf: (clone: string | null) => ['memory', clone ?? ''] as const,
  networkSettings: ['network-settings'] as const,
  storage: ['storage'] as const,
  largeScans: ['large-scans'] as const,
  storageKept: ['storage', 'kept'] as const,
  logs: ['logs'] as const,
  themes: ['themes'] as const,
  themeDetail: (id: string) => ['themes', 'detail', id] as const,
  themeCss: ['themes', 'css'] as const,
  cloneDesignSystems: (clone: string) => ['design-systems', 'clone', clone] as const,
  projectDesignSystems: ['design-systems', 'projects'] as const,
  recordLimits: ['record-limit'] as const,
  recordLimit: (repo: string) => ['record-limit', repo] as const,
  voice: ['voice'] as const,
  /** Where a take would go from one composer (ADR 0168). */
  voiceAt: (thread: string | null | undefined, workspace: string | null | undefined) =>
    ['voice', thread ?? '', workspace ?? ''] as const,
  voiceSettings: ['voice', 'settings'] as const,
  models: ['models'] as const,
  localWeb: ['local-web'] as const,
  modelSearch: (words: string) => ['models', 'search', words] as const,
  modelFiles: (repo: string) => ['models', 'files', repo] as const,
  branches: (clone: string) => ['branches', clone] as const,
  projects: ['projects'] as const,
  found: ['projects', 'found'] as const,
  subfolders: (dir: string) => ['subfolders', dir] as const,
  org: ['org'] as const,
  people: ['org', 'people'] as const,
  devices: ['devices'] as const,
  lan: ['lan'] as const,
  links: (thread: string) => ['links', thread] as const,
  notificationSettings: ['notification-settings'] as const,
  status: ['status'] as const,
  update: ['update'] as const,
  daemon: ['daemon'] as const,
  skills: ['skills'] as const,
  threadSkills: (id: string) => ['thread', id, 'skills'] as const,
  chatSettings: ['chat-settings'] as const,
  // Under `threads`, which the bus refreshes when workspaces or org policies change.
  workspaces: ['threads', 'workspaces'] as const,
  // Under `threads` too: the daemon announces a change to them as one to threads.
  accounts: ['threads', 'accounts'] as const,
}

export function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

import type { ThreadSummary } from './api'
import { isChat } from './chats'
import { busy } from './sections'

/** Threads by project: the repositories they were recorded in, for now (ADR 0020). */
export function projects(threads: ThreadSummary[]): [string, ThreadSummary[]][] {
  const byRepo = new Map<string, ThreadSummary[]>()
  for (const thread of [...threads].sort((a, b) => b.created_ms - a.created_ms)) {
    const repo = thread.repo || 'no remote'
    const inRepo = byRepo.get(repo)
    if (inRepo) inRepo.push(thread)
    else byRepo.set(repo, [thread])
  }
  // The project last worked in first, as the person comes back to it; by name between equals.
  const latest = (inRepo: ThreadSummary[]) => Math.max(...inRepo.map((thread) => thread.last_ms))
  return [...byRepo.entries()].sort(([a, inA], [b, inB]) => latest(inB) - latest(inA) || a.localeCompare(b))
}

/** Keep busy projects in name order as agents reply. The rest retain their activity order. */
export function sidebarProjects(threads: ThreadSummary[], now: number, nameOf: (repo: string) => string) {
  const groups = projects(threads)
  const active = new Map<string, string>()
  for (const [repo, rows] of groups) {
    if (rows.some((thread) => busy(thread, now))) active.set(repo, nameOf(repo))
  }
  return groups.sort(([a], [b]) => {
    const left = active.get(a)
    const right = active.get(b)
    if (left === undefined) return right === undefined ? 0 : 1
    if (right === undefined) return -1
    return left.localeCompare(right, undefined, { sensitivity: 'base', numeric: true }) || a.localeCompare(b)
  })
}

const FORGES: [string, string][] = [
  ['github.com', 'GitHub'],
  ['gitlab.com', 'GitLab'],
  ['codeberg.org', 'Codeberg'],
  ['bitbucket.org', 'Bitbucket'],
]

/** The forge a repository's remote is on, by name, when it is a known one. */
export function forgeOf(repo: string): string | undefined {
  const host = repo.split('/')[0]?.toLowerCase()
  return FORGES.find(([known]) => host === known)?.[1]
}

/** A folder's path as it reads in a sentence: from the home folder as `~`, and only its last parts when it runs long. */
export function shortPath(path: string): string {
  const home = path.replace(/^(\/home\/[^/]+|\/Users\/[^/]+|[A-Za-z]:\\Users\\[^\\]+)(?=[/\\]|$)/, '~')
  const parts = home.split(/[/\\]/)
  return parts.length > 4 ? `…/${parts.slice(-3).join('/')}` : home
}

/** The last part of a repository's identity, its name. */
/** Whether `repo` is a multi-repo project's key (ADR 0225). */
export function isMulti(repo: string): boolean {
  return repo.startsWith('silt:multi/')
}

export function projectName(repo: string): string {
  if (isChat(repo)) return 'Chats'
  return repo.split('/').filter(Boolean).pop() ?? repo
}

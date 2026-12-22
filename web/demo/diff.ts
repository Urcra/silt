import type { DiffStat, DiffStatsPage, DiffTotals } from '../src/api.generated'
import { lineDiff } from '../src/lineDiff'

/** A file as a thread found it and as it left it; `null` where it didn't exist. */
export interface Changed {
  before: string | null
  after: string | null
  /** Its change as git wrote it, for a file the demo has only the changed lines of. */
  patch?: string
}

export type Files = Record<string, Changed>

const CONTEXT = 3

interface Line {
  mark: ' ' | '+' | '-'
  text: string
  old: number
  now: number
}

function linesOf({ before, after, patch }: Changed): Line[] {
  if (patch !== undefined) return patchLines(patch)
  const text = (side: string | null) => (side ?? '').replace(/\n$/, '')
  const one = (side: string | null, mark: '+' | '-') =>
    side === null
      ? []
      : text(side)
          .split('\n')
          .map((line) => ({ mark, line }))
  const marked =
    before === null || after === null
      ? [...one(before, '-'), ...one(after, '+')]
      : (lineDiff(text(before), text(after)) ?? []).map(({ kind, text: line }) => ({
          mark: kind === 'same' ? (' ' as const) : kind === 'added' ? ('+' as const) : ('-' as const),
          line,
        }))
  let old = 1
  let now = 1
  return marked.map(({ mark, line }) => {
    const at = { mark, text: line, old, now }
    if (mark !== '+') old += 1
    if (mark !== '-') now += 1
    return at
  })
}

/** A patch's changed lines, for their counts; what's drawn is the patch itself. */
function patchLines(patch: string): Line[] {
  const body = patch.slice(patch.indexOf('\n@@') + 1).split('\n')
  return body.flatMap((line) =>
    line[0] === '+' || line[0] === '-' ? [{ mark: line[0], text: line.slice(1), old: 0, now: 0 }] : [],
  )
}

function hunksOf(lines: Line[]): Line[][] {
  const hunks: Line[][] = []
  let last = -Infinity
  lines.forEach((line, index) => {
    if (line.mark === ' ') return
    const from = Math.max(index - CONTEXT, last + 1, 0)
    if (hunks.length === 0 || index - CONTEXT > last + 1) hunks.push([])
    hunks[hunks.length - 1].push(...lines.slice(from, index + CONTEXT + 1).filter((_, offset) => from + offset > last))
    last = Math.max(last, Math.min(index + CONTEXT, lines.length - 1))
  })
  return hunks
}

function fileDiff(path: string, changed: Changed): string {
  if (changed.patch !== undefined) return changed.patch
  const head = [
    `diff --git a/${path} b/${path}`,
    `--- ${changed.before === null ? '/dev/null' : `a/${path}`}`,
    `+++ ${changed.after === null ? '/dev/null' : `b/${path}`}`,
  ]
  const body = hunksOf(linesOf(changed)).flatMap((hunk) => {
    const count = (skipped: string) => hunk.filter((line) => line.mark !== skipped).length
    const [old, now] = [count('+'), count('-')]
    return [
      `@@ -${old ? hunk[0].old : 0},${old} +${now ? hunk[0].now : 0},${now} @@`,
      ...hunk.map((line) => line.mark + line.text),
    ]
  })
  return `${[...head, ...body].join('\n')}\n`
}

const changedOnly = (files: Files) =>
  Object.entries(files)
    .filter(([, changed]) => changed.patch !== undefined || changed.before !== changed.after)
    .sort(([a], [b]) => a.localeCompare(b))

/** The files' changes as `git diff` writes them, or one file's. */
export function diffOf(files: Files, path?: string | null): string {
  return changedOnly(files)
    .filter(([name]) => !path || name === path)
    .map(([name, changed]) => fileDiff(name, changed))
    .join('')
}

function statOf(path: string, changed: Changed): DiffStat {
  const lines = linesOf(changed)
  return {
    path,
    old_path: null,
    added: lines.filter((line) => line.mark === '+').length,
    removed: lines.filter((line) => line.mark === '-').length,
    binary: false,
    size: fileDiff(path, changed).length,
  }
}

export function statsOf(files: Files, filter = ''): DiffStatsPage {
  const all = changedOnly(files).map(([path, changed]) => statOf(path, changed))
  const stats = all.filter((stat) => stat.path.includes(filter))
  const sum = (of: (stat: DiffStat) => number) => all.reduce((total, stat) => total + of(stat), 0)
  const totals: DiffTotals = {
    files: all.length,
    added: sum((stat) => stat.added),
    removed: sum((stat) => stat.removed),
    size: sum((stat) => stat.size),
  }
  return { totals, matched: stats.length, offset: 0, stats, counting: false }
}

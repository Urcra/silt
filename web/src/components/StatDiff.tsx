import { useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { type DiffSpec, type DiffStat, api } from '../api'
import { badgeOf, bytes } from '../diffParse'
import { appHref, filePath } from '../permalink'
import { keys, message } from '../query'
import { Counts, DiffBlock, Icon, Skeleton, cx } from '../ui'
import { type Commenting, DiffView } from './DiffView'
import { PagedStats } from './PagedStats'

/** Which diff: one turn's, or the thread's since a base. */
export type DiffOf = DiffSpec

/** A row's height before it's measured: a file's name, its size and counts, on one line. */
const ROW = 30

/** A diff too large to read whole: its files from their stats, a page at a time as they're scrolled to, each read and
 * drawn only once opened (ADR 0060, ADR 0193). */
export function FilesByStats({
  thread,
  of,
  settled,
  filter,
  commenting,
  mr,
}: {
  thread: string
  of: DiffOf
  /** A turn that ended, whose stats don't change. */
  settled?: boolean
  /** Only the files whose path holds this. */
  filter?: string
  commenting?: Commenting
  /** A merge request's diff rather than the thread's. */
  mr?: string
}) {
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set())
  const toggle = (path: string) => {
    const next = new Set(open)
    if (!next.delete(path)) next.add(path)
    setOpen(next)
  }
  return (
    <PagedStats
      testId="diff-by-file"
      ask={{ thread, spec: of, settled, filter, mr }}
      estimate={ROW}
      row={(stat) =>
        stat === undefined ? (
          <div className="pb-1">
            <Skeleton className="h-[26px]" />
          </div>
        ) : (
          <div className="pb-1">
            <div className="overflow-clip rounded-md border border-line bg-elevated">
              <div
                className={cx(
                  'sticky top-[var(--sticky-top,0px)] z-[5] flex items-center gap-2 bg-surface-1 px-2 py-1 font-mono text-2xs text-fg-2',
                  open.has(stat.path) && 'border-b border-line',
                )}
              >
                <button
                  type="button"
                  aria-expanded={open.has(stat.path)}
                  aria-label={`${open.has(stat.path) ? 'fold' : 'open'} ${stat.path}`}
                  onClick={() => toggle(stat.path)}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left hover:text-fg-1 max-md:min-h-11"
                >
                  <Icon
                    name="chevronDown"
                    className={cx('h-3 w-3 shrink-0 transition-transform', !open.has(stat.path) && '-rotate-90')}
                  />
                  <span className="min-w-0 truncate text-fg-1" title={stat.path}>
                    {stat.path}
                    {stat.old_path && <span className="ml-2 text-fg-2">renamed from {stat.old_path}</span>}
                  </span>
                </button>
                <span className="whitespace-nowrap">{bytes(stat.size)}</span>
                <Counts added={stat.added} removed={stat.removed} binary={badgeOf(stat.binary, stat.unrecorded, stat.not_kept)} />
                <a
                  aria-label="view file"
                  className="font-sans text-accent-fg hover:text-fg-1"
                  href={appHref(filePath(thread, stat.path))}
                >
                  View file
                </a>
              </div>
              {open.has(stat.path) && <OneFile thread={thread} of={of} path={stat.path} commenting={commenting} mr={mr} />}
            </div>
          </div>
        )
      }
    />
  )
}

/** How tall a file's lines are held while they're on their way, by how many it changed. */
function pendingHeight(stat: DiffStat): string {
  const lines = stat.added + stat.removed
  if (lines <= 3) return 'h-6'
  if (lines <= 12) return 'h-16'
  return 'h-32'
}

/** A diff read whole, its files drawn from their stats while their lines are on their way, each as it will show with
 * its lines' room held: the panel lists what changed at once rather than one block, and doesn't jump when the lines
 * come (#877). */
export function PendingFiles({ stats }: { stats: DiffStat[] }) {
  return (
    <div data-testid="diff-pending" aria-busy="true" className="flex flex-col gap-3">
      {stats.map((stat) => (
        <DiffBlock
          key={stat.path}
          path={
            <>
              {stat.path}
              {stat.old_path && <span className="ml-2 text-fg-2">renamed from {stat.old_path}</span>}
            </>
          }
          actions={
            <Counts added={stat.added} removed={stat.removed} binary={badgeOf(stat.binary, stat.unrecorded, stat.not_kept)} />
          }
        >
          <div className="p-2">
            <Skeleton className={pendingHeight(stat)} />
          </div>
        </DiffBlock>
      ))}
    </div>
  )
}

/** One file's lines, unified, as a file opened from a list has less room. */
export function OneFile({
  thread,
  of,
  path,
  commenting,
  mr,
}: {
  thread: string
  of: DiffOf
  path: string
  commenting?: Commenting
  mr?: string
}) {
  const hidden = { hideGit: of.hideGit ?? false, hideOthers: of.hideOthers ?? false }
  const diff = useQuery<string>({
    queryKey: mr !== undefined ? keys.mrFile(mr, hidden, path) : keys.diffFile(thread, of, path),
    queryFn: () => (mr !== undefined ? api.mrDiff(mr, hidden, path) : api.diff(thread, { ...of, path })),
  })
  if (diff.error) return <p className="px-3 py-2 text-sm text-danger">{message(diff.error)}</p>
  if (diff.data === undefined) return <Skeleton className="m-2 h-12" />
  return <DiffView text={diff.data} commenting={commenting} bare />
}

import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { type DiffSpec, type DiffStatsPage, type Hidden, api } from './api'
import { MANY_FILES } from './diffParse'
import { keys } from './query'
import { hosted } from './served'

/** Files in a page of a diff's stats: the daemon's first page, which holds every file of a diff read whole (ADR 0193). */
export const STATS_PAGE = 300

if (STATS_PAGE < MANY_FILES) throw new Error('a diff read whole must come in one page of stats')

/** Which page of a diff's stats: its files whose path holds `filter`, from the `page`th page on. */
export interface StatsAsk {
  thread: string
  spec: DiffSpec
  /** A turn that ended, whose files no longer change. */
  settled?: boolean
  filter?: string
  page?: number
  /** A merge request's diff rather than the thread's (`spec` then says only what it hides). */
  mr?: string
}

export function statsKey({ thread, spec, settled = false, filter = '', page = 0, mr }: StatsAsk) {
  if (mr !== undefined) return keys.mrStats(mr, hiddenOf(spec), filter, page)
  return settled ? keys.settledTurnStats(thread, spec, filter, page) : keys.diffStats(thread, spec, filter, page)
}

function hiddenOf(spec: DiffSpec): Hidden {
  return { hideGit: spec.hideGit ?? false, hideOthers: spec.hideOthers ?? false }
}

/** A page of a diff's stats as a query: asked once however many components show it, and given up once none does. */
export function statsQuery(ask: StatsAsk) {
  const filter = ask.filter?.trim() ?? ''
  const page = ask.page ?? 0
  return {
    queryKey: statsKey({ ...ask, filter, page }),
    queryFn: ({ signal }: { signal: AbortSignal }) => {
      const asked = { offset: page * STATS_PAGE, limit: STATS_PAGE, filter }
      return ask.mr !== undefined
        ? api.mrDiffStats(ask.mr, hiddenOf(ask.spec), asked, signal)
        : api.diffStats(ask.thread, ask.spec, asked, signal)
    },
    staleTime: ask.settled ? Infinity : undefined,
    // A diff too large to read whole answers its first page while its files are counted: asked again, the daemon
    // answers once they are.
    refetchInterval: (query: { state: { data?: DiffStatsPage } }) => (query.state.data?.counting ? 100 : false),
    // A filter typed further shows the files it matched until those it matches now are in.
    placeholderData: filter ? keepPreviousData : undefined,
  }
}

/** Whether a page can ask for `ask`'s stats: a server holds a merge request's diff, but no thread's yet, and each
 * ask of one failed, again at every poll of a hosted page (#782). */
export function statsServed(ask: Pick<StatsAsk, 'mr'>): boolean {
  return ask.mr !== undefined || !hosted()
}

/** A diff's totals and first page of files, which is every file of a diff read whole. */
export function useDiffStats(ask: StatsAsk, enabled = true) {
  return useQuery({ ...statsQuery(ask), enabled: enabled && statsServed(ask) })
}

import { useQueries } from '@tanstack/react-query'
import { useVirtualizer } from '@tanstack/react-virtual'
import { type ReactNode, useCallback, useLayoutEffect, useRef, useState } from 'react'
import type { DiffStat } from '../api'
import { STATS_PAGE, type StatsAsk, statsQuery, useDiffStats } from '../diffStats'
import { cx } from '../ui'

/** The nearest element around `element` that scrolls. */
function scrollerOf(element: HTMLElement | null): HTMLElement | null {
  for (let at = element?.parentElement; at; at = at.parentElement) {
    const { overflowY } = getComputedStyle(at)
    if (overflowY === 'auto' || overflowY === 'scroll') return at
  }
  return (document.scrollingElement as HTMLElement | null) ?? null
}

/**
 * A diff's files, a row each, drawing only the rows in view and asking for their pages of stats as they're scrolled
 * to: a diff of 200,000 files listed whole was 2.3 million elements and gigabytes in the tab (ADR 0193). It scrolls
 * with whatever scrolls around it.
 */
export function PagedStats({
  ask,
  estimate,
  row,
  className,
  testId,
}: {
  /** Which diff, and the filter on its files. */
  ask: Omit<StatsAsk, 'page'>
  /** A row's height before it's measured, in pixels. */
  estimate: number
  /** A file's row; `undefined` while its page is on its way. */
  row: (stat: DiffStat | undefined, index: number) => ReactNode
  className?: string
  testId?: string
}) {
  const first = useDiffStats({ ...ask, page: 0 })
  const count = Number(first.data?.matched ?? 0)
  const list = useRef<HTMLDivElement>(null)
  const [scroller, setScroller] = useState<HTMLElement | null>(null)
  // Where the list starts in what scrolls, which what's above it can move.
  const [margin, setMargin] = useState(0)
  useLayoutEffect(() => setScroller(scrollerOf(list.current)), [])
  useLayoutEffect(() => {
    const element = list.current
    if (!element || !scroller) return undefined
    const measure = () =>
      setMargin(Math.round(element.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop))
    measure()
    const observer = new ResizeObserver(measure)
    observer.observe(scroller)
    for (const child of Array.from(scroller.children)) observer.observe(child)
    scroller.addEventListener('scroll', measure, { passive: true })
    return () => {
      observer.disconnect()
      scroller.removeEventListener('scroll', measure)
    }
  }, [scroller])
  const [pages, setPages] = useState<number[]>([])
  const loaded = useQueries({ queries: pages.map((page) => statsQuery({ ...ask, page })) })
  const statOf = (index: number): DiffStat | undefined => {
    const page = Math.floor(index / STATS_PAGE)
    const data = page === 0 ? first.data : loaded[pages.indexOf(page)]?.data
    return data?.stats[index - page * STATS_PAGE]
  }
  const keyOf = useCallback((index: number) => index, [])
  const virtual = useVirtualizer({
    count,
    getScrollElement: () => scroller,
    getItemKey: keyOf,
    estimateSize: () => estimate,
    overscan: 8,
    scrollMargin: margin,
  })
  const items = virtual.getVirtualItems()
  const filter = ask.filter?.trim() ?? ''
  const none = filter !== '' && first.data !== undefined && count === 0 && !first.isPlaceholderData
  // The pages past the first that the rows in view are on, asked for once each.
  const inView = [...new Set(items.map((item) => Math.floor(item.index / STATS_PAGE)))].filter((page) => page > 0)
  const wanted = inView.join(',')
  useLayoutEffect(() => {
    setPages(wanted ? wanted.split(',').map(Number) : [])
  }, [wanted])
  return (
    <div
      ref={list}
      data-testid={testId}
      className={cx('relative', className)}
      style={{ height: none ? undefined : virtual.getTotalSize() }}
      data-count={count}
    >
      {none && <p className="px-2 py-1 text-xs text-fg-2">No files match “{filter}”.</p>}
      {items.map((item) => (
        <div
          key={item.key}
          data-index={item.index}
          ref={virtual.measureElement}
          className="absolute left-0 w-full"
          style={{ top: item.start - margin }}
        >
          {row(statOf(item.index), item.index)}
        </div>
      ))}
    </div>
  )
}

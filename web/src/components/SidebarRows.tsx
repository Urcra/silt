import { useRouterState } from '@tanstack/react-router'
import { useVirtualizer } from '@tanstack/react-virtual'
import { type ReactNode, useContext, useEffect, useMemo, useRef, useState } from 'react'
import type { ThreadSummary } from '../api'
import { InVirtualList, SidebarScroll } from '../sidebarScroll'
import { observeRect, observedSize, windowRect } from '../virtualRows'

/** From how many rows a list in the sidebar draws only those in view; shorter ones draw every row, as before. */
export const VIRTUAL_FROM = 80

/** Measures a row, by the `data-index` on it. */
export type Measure = (row: HTMLElement | null) => void

/**
 * A list of the sidebar's threads, `ul` and all, drawing only the rows in its scrolling list's view and some either
 * side once it holds `VIRTUAL_FROM` or more: unfolding a project with hundreds of threads mounted every one. Spacers
 * keep its height, so the scroll bar and what's below stay where they were. Each row puts `data-index` and `measure`
 * on its outer element. Tabbing still walks every row, as the browser scrolls each focused row into view and the rows
 * after it are drawn; find in page finds only the rows drawn.
 */
export function SidebarRows<T>({
  rows,
  threadOf,
  render,
}: {
  rows: T[]
  threadOf: (row: T) => ThreadSummary
  render: (row: T, index?: number, measure?: Measure) => ReactNode
}) {
  if (rows.length < VIRTUAL_FROM) return <ul>{rows.map((row) => render(row))}</ul>
  return <Virtual rows={rows} threadOf={threadOf} render={render} />
}

function Virtual<T>({
  rows,
  threadOf,
  render,
}: {
  rows: T[]
  threadOf: (row: T) => ThreadSummary
  render: (row: T, index?: number, measure?: Measure) => ReactNode
}) {
  const { scroll, onLayout } = useContext(SidebarScroll)
  const list = useRef<HTMLUListElement>(null)
  // Where the list starts in the sidebar's scrolling list: what's above it unfolding moves it.
  const [margin, setMargin] = useState(0)
  useEffect(() => {
    const measure = () => {
      const scroller = scroll.current
      const start = list.current
      if (scroller && start)
        setMargin(start.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop)
    }
    measure()
    return onLayout(measure)
  }, [scroll, onLayout])
  const virtual = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scroll.current,
    getItemKey: (index) => threadOf(rows[index]!).id,
    estimateSize: () => 40,
    overscan: 10,
    scrollMargin: margin,
    initialRect: windowRect(),
    measureElement: observedSize,
    observeElementRect: observeRect,
  })
  // The thread open shows in the list however far down it is, as a drawn row scrolls itself into view.
  const ids = useMemo(() => new Map(rows.map((row, index) => [threadOf(row).id, index])), [rows, threadOf])
  const open = useRouterState({
    select: (state) => {
      const path = state.location.pathname
      const id = path.startsWith('/t/') ? path.slice(3) : null
      return id !== null && ids.has(id) ? id : null
    },
  })
  const at = useRef(ids)
  at.current = ids
  useEffect(() => {
    const index = open === null ? undefined : at.current.get(open)
    if (index === undefined) return
    // Drawn, it's brought into view once; the virtualizer's own scroll keeps correcting for frames after, and would
    // pull the list back from where the person scrolls it meanwhile.
    const drawn = list.current?.querySelector(`:scope > [data-index="${index}"]`)
    if (drawn) drawn.scrollIntoView?.({ block: 'nearest' })
    else virtual.scrollToIndex(index, { align: 'auto' })
  }, [open, virtual])
  const items = virtual.getVirtualItems()
  const before = items.length > 0 ? items[0]!.start - margin : 0
  const after = items.length > 0 ? virtual.getTotalSize() - (items.at(-1)!.end - margin) : 0
  return (
    <InVirtualList.Provider value>
      <ul ref={list}>
        {before > 0 && <li aria-hidden="true" style={{ height: before }} />}
        {items.map((item) => render(rows[item.index]!, item.index, virtual.measureElement))}
        {after > 0 && <li aria-hidden="true" style={{ height: after }} />}
      </ul>
    </InVirtualList.Provider>
  )
}

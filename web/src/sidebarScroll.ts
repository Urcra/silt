import { type RefObject, createContext, useEffect, useMemo, useRef } from 'react'

/** Whether a row is in a list drawing only what's in view, which mounts it each time it's scrolled near. */
export const InVirtualList = createContext(false)

/** The sidebar's scrolling list, and a way to hear that something in it changed size, which moves what's below. */
export interface SidebarScroll {
  scroll: RefObject<HTMLElement | null>
  onLayout: (listener: () => void) => () => void
}

export const SidebarScroll = createContext<SidebarScroll>({ scroll: { current: null }, onLayout: () => () => undefined })

/**
 * Watches the sidebar's list and each part of it: a project unfolding or a section appearing moves the lists below it,
 * which then measure again where they start. Reported by observers, after the browser's layout, so nothing forces one.
 */
export function useSidebarScroll(): SidebarScroll {
  const scroll = useRef<HTMLElement>(null)
  const listeners = useRef(new Set<() => void>())
  useEffect(() => {
    const nav = scroll.current
    if (!nav || typeof ResizeObserver === 'undefined') return
    const changed = () => {
      for (const listener of listeners.current) listener()
    }
    const sizes = new ResizeObserver(changed)
    const watch = () => {
      sizes.disconnect()
      sizes.observe(nav)
      for (const part of nav.children) sizes.observe(part)
    }
    watch()
    const parts = new MutationObserver(() => {
      watch()
      changed()
    })
    parts.observe(nav, { childList: true })
    return () => {
      sizes.disconnect()
      parts.disconnect()
    }
  }, [])
  return useMemo(
    () => ({
      scroll,
      onLayout: (listener) => {
        listeners.current.add(listener)
        return () => listeners.current.delete(listener)
      },
    }),
    [],
  )
}

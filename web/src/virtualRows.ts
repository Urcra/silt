import type { Virtualizer } from '@tanstack/react-virtual'

/**
 * A row's size from the `ResizeObserver`'s report, else what's known or estimated. The virtualizer's own measure reads
 * each row as it mounts, which forces a layout of everything drawn with it; the observer reports after the browser's.
 */
export function observedSize<S extends Element, I extends Element>(
  element: I,
  entry: ResizeObserverEntry | undefined,
  instance: Virtualizer<S, I>,
): number {
  const box = entry?.borderBoxSize?.[0]
  if (box) return Math.round(box.blockSize)
  const index = instance.indexFromElement(element)
  return instance.itemSizeCache.get(instance.options.getItemKey(index)) ?? instance.options.estimateSize(index)
}

/** The view a list assumes until its scrolling element is measured, so its first render draws rows rather than none. */
export function windowRect() {
  return { width: 0, height: typeof window === 'undefined' ? 0 : window.innerHeight }
}

/**
 * Follows the scrolling element's size by a `ResizeObserver` alone. The virtualizer's own reads it as it starts, which
 * forces a layout of all just drawn; until the observer's first report, the list draws with `windowRect`.
 */
export function observeRect<S extends Element, I extends Element>(
  instance: Virtualizer<S, I>,
  changed: (rect: { width: number; height: number }) => void,
) {
  const element = instance.scrollElement
  if (!element || typeof ResizeObserver === 'undefined') return
  const observer = new ResizeObserver(() => changed({ width: element.clientWidth, height: element.clientHeight }))
  observer.observe(element)
  return () => observer.disconnect()
}

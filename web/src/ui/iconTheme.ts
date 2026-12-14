// Active icon set and custom SVG path overrides for the shown appearance
// (ADR 0174). One shared observer tracks `data-theme` and system dark mode
// so mounting dozens of icons adds no per-icon observers.

import { useSyncExternalStore } from 'react'
import type { ThemeIconsView } from '../api.generated'

export const DEFAULT_ICONS: ThemeIconsView = { style: 'nous', stroke: 'regular', overrides: {} }

let lightIcons: ThemeIconsView = DEFAULT_ICONS
let darkIcons: ThemeIconsView = DEFAULT_ICONS
let previewIcons: ThemeIconsView | null = null
let active: ThemeIconsView = DEFAULT_ICONS

const listeners = new Set<() => void>()
let observing = false

function shownAppearance(): 'light' | 'dark' {
  if (typeof document === 'undefined') return 'light'
  const picked = document.documentElement.dataset.theme
  if (picked === 'light' || picked === 'dark') return picked
  return typeof window !== 'undefined' && window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

function normalize(icons?: ThemeIconsView | null): ThemeIconsView {
  if (!icons) return DEFAULT_ICONS
  return {
    style: icons.style || 'nous',
    stroke: icons.stroke || 'regular',
    overrides: icons.overrides ?? {},
  }
}

function recompute() {
  const next = previewIcons ?? (shownAppearance() === 'dark' ? darkIcons : lightIcons)
  if (next === active) return
  active = next
  for (const listener of listeners) listener()
}

function ensureObserving() {
  if (observing || typeof document === 'undefined') return
  observing = true
  const observer = new MutationObserver(recompute)
  observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] })
  const media = typeof window !== 'undefined' ? window.matchMedia?.('(prefers-color-scheme: dark)') : undefined
  media?.addEventListener('change', recompute)
}

export function setThemeIcons(light?: ThemeIconsView | null, dark?: ThemeIconsView | null) {
  lightIcons = normalize(light)
  darkIcons = normalize(dark)
  recompute()
}

export function setPreviewIcons(icons?: ThemeIconsView | null) {
  previewIcons = icons ? normalize(icons) : null
  recompute()
}

export function clearPreviewIcons() {
  if (previewIcons === null) return
  previewIcons = null
  recompute()
}

function subscribe(listener: () => void) {
  ensureObserving()
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function getActiveIcons(): ThemeIconsView {
  return active
}

export function useActiveIcons(): ThemeIconsView {
  return useSyncExternalStore(subscribe, getActiveIcons, () => DEFAULT_ICONS)
}

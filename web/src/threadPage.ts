/** A thread's page, once loaded: in a chunk of its own with all it imports that the first screen doesn't (vite.config.ts). */
let loaded: typeof import('./components/ThreadView') | undefined

/** Loads a thread's page. */
export const threadView = () => import('./components/ThreadView').then((module) => (loaded = module))

/** The thread's page if it has loaded, for its route to draw at once rather than suspend. */
export const loadedThreadView = () => loaded

/** Loads a thread's page once the first screen is drawn, so the first thread opened doesn't wait for it. */
export function preloadThreadView() {
  const load = () => void threadView()
  if ('requestIdleCallback' in window) requestIdleCallback(load, { timeout: 2000 })
  else setTimeout(load, 200)
}

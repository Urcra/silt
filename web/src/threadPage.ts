/** A thread's page, in a chunk of its own with all it imports that the first screen doesn't (vite.config.ts). */
export const threadView = () => import('./components/ThreadView')

/** Loads a thread's page once the first screen is drawn, so the first thread opened doesn't wait for it. */
export function preloadThreadView() {
  const load = () => void threadView()
  if ('requestIdleCallback' in window) requestIdleCallback(load, { timeout: 2000 })
  else setTimeout(load, 200)
}

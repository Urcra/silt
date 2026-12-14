import { StrictMode, Suspense, lazy } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'
import { linkToken } from './links'
import { preloadThreadView } from './threadPage'
import { takeTokenFromUrl } from './api'
import { earlyAnswers, seedEarly } from './firstReads'
import { queryClient } from './query'
import { legacyPath } from './legacy'
import { workerRefused } from './notifier'
import { startPageLog } from './pageLog'
import { hosted, onLan } from './served'
import { startTheme } from './theme'

startTheme()
const moved = legacyPath(window.location.hash)
if (moved) window.history.replaceState(null, '', moved)

// A read-only link to one artifact is this bundle too, with nothing of the app but the artifact (ADR 0073).
const linked = document.querySelector('meta[name="silt-link"]') ? linkToken(window.location.pathname) : null
// Loaded only for a link, so the app's first screen doesn't carry the artifact viewer.
const LinkedArtifact = lazy(() => import('./components/LinkedArtifact').then((module) => ({ default: module.LinkedArtifact })))
if (linked) {
  createRoot(document.getElementById('root')!).render(
    <StrictMode>
      <Suspense fallback={null}>
        <LinkedArtifact token={linked} />
      </Suspense>
    </StrictMode>,
  )
} else {
  startPageLog()
  void Promise.all([takeTokenFromUrl(), earlyAnswers()]).finally(() => {
    seedEarly(queryClient)
    createRoot(document.getElementById('root')!).render(
      <StrictMode>
        <App />
      </StrictMode>,
    )
    preloadThreadView()
  })
  // Installed to a phone's home screen, the hosted app runs with its worker (ADR 0028), as does a machine's app on a
  // phone paired over its network (ADR 0112).
  if (hosted() || onLan()) void workerRefused()
}

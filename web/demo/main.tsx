// The app itself, as the desktop app shows it, on a daemon that lives in the page (`daemon.ts`). The landing page
// frames it, so people can use Silt before installing it.

import { createMemoryHistory } from '@tanstack/react-router'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './demo.css'
import { followPage, forgetful, keepLinksInside, quietFocus, scrollInside } from './frame'
import { install } from './daemon'
import { BUMP, STAGING } from './world'

/** The parts of the demo the page around it can open, by the names it asks for them. */
const PLACES: Record<string, string> = {
  sandbox: `/t/${STAGING}`,
  auto: `/t/${BUMP}`,
  offline: '/settings/network',
  rules: '/settings/workspaces',
  new: '/',
  usage: '/settings/usage',
}

forgetful()
quietFocus()
scrollInside()
install()

// After the stand-ins: the app reads its storage and its daemon as it loads.
const [{ default: App }, { router }] = await Promise.all([import('../src/App'), import('../src/router')])
router.update({ ...router.options, basepath: '/', history: createMemoryHistory({ initialEntries: [PLACES.sandbox] }) })
keepLinksInside((path) => router.history.push(path))
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
followPage((place) => PLACES[place] && router.history.push(PLACES[place]))

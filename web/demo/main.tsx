// The app itself, as the desktop app shows it, on a daemon that lives in the page (`daemon.ts`). The landing page
// frames it, so people can use Silt before installing it.

import { createMemoryHistory } from '@tanstack/react-router'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './demo.css'
import { followPage, forgetful, keepLinksInside, quietFocus, scrollInside } from './frame'
import { install } from './daemon'
import { DIGESTS_THREAD, PORTS_THREAD, SIGN_THREAD } from './silt'

/** The parts of the demo the page around it can open, by the names it asks for them. */
const PLACES: Record<string, string> = {
  work: `/t/${DIGESTS_THREAD}`,
  sandbox: `/t/${PORTS_THREAD}`,
  auto: `/t/${SIGN_THREAD}`,
  offline: '/settings/network',
  rules: '/settings/workspaces',
  usage: '/settings/usage',
}

forgetful()
quietFocus()
scrollInside()
install()

// After the stand-ins: the app reads its storage and its daemon as it loads.
const [{ default: App }, { router }] = await Promise.all([import('../src/App'), import('../src/router')])
router.update({ ...router.options, basepath: '/', history: createMemoryHistory({ initialEntries: [PLACES.work] }) })
keepLinksInside((path) => router.history.push(path))
createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
)
followPage((place) => PLACES[place] && router.history.push(PLACES[place]))

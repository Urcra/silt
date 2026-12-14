import '@testing-library/jest-dom/vitest'
import { cleanup } from '@testing-library/react'
import { afterEach } from 'vitest'

// Testing Library unmounts after each test by itself only where `afterEach`
// is a global, which vitest's isn't here. Left mounted, a tree's timers and
// deferred renders run after the file's jsdom is gone, and React's scheduler
// fails the whole run on "window is not defined".
afterEach(cleanup)

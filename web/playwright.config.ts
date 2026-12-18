import { defineConfig } from '@playwright/test'

// Playwright's own Chromium on every machine, so the screen references match
// wherever they're taken; a cloud session's setup script installs it
// (scripts/cloud-setup.sh). SILT_E2E_CHROMIUM picks another.
const executablePath = process.env.SILT_E2E_CHROMIUM

// The daemons the fixtures start run a build of this clone, which would fetch
// `main` and show an update the screen references don't (ADR 0100).
process.env.SILT_UPDATE_CHECK = 'never'

export default defineConfig({
  testDir: './e2e',
  globalSetup: './e2e/global-setup.ts',
  // Each spec file sets up its own daemons and servers, in a temporary
  // SILT_HOME on free ports, so two files run at once; a file's tests share
  // its setup, so they run in order. SILT_E2E_WORKERS sets how many.
  fullyParallel: false,
  workers: Number(process.env.SILT_E2E_WORKERS ?? 2),
  // The committed references are rendered by Linux CI. Keep running the
  // browser interactions on macOS, where Chromium rasterizes them differently.
  ignoreSnapshots: process.platform === 'darwin',
  projects: [
    { name: 'e2e', testIgnore: /(perf|real|hosted|machines)\.spec\.ts/ },
    // Timed (ADR 0034), so alone, once the others are done.
    { name: 'perf', testMatch: /perf\.spec\.ts/, dependencies: ['e2e'] },
    // On the store shaped like real use, reported only (ADR 0179); it needs silt-bench beside `$SILT`.
    { name: 'real', testMatch: /real\.spec\.ts/, dependencies: ['perf'] },
    // The hosted app on a server holding that store, with latency added, reported only (ADR 0179).
    { name: 'hosted', testMatch: /hosted\.spec\.ts/, dependencies: ['real'] },
    // Switching machines as the desktop app does, to and from that store, reported only (ADR 0179).
    { name: 'machines', testMatch: /machines\.spec\.ts/, dependencies: ['hosted'] },
  ],
  // Tests wait for what the page shows, not for a time. These deadlines only
  // catch a hang: a loaded runner with gates side by side takes many times
  // its usual time over an agent's turn or a sync, and a wait that holds
  // returns at once however long it may take.
  timeout: 120_000,
  expect: { timeout: 30_000, toPass: { timeout: 60_000 } },
  reporter: 'list',
  use: { browserName: 'chromium', trace: 'retain-on-failure', launchOptions: { executablePath } },
  // One reference per screen and variant, whatever machine takes it (ADR 0039).
  snapshotPathTemplate: '{testDir}/{testFileName}-snapshots/{arg}{ext}',
})

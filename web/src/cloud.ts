// What the web UI knows of cloud threads without drawing them (ADR 0218).

import type { ThreadSummary } from './api'
import { hosted } from './served'

/** Whether this page can send a Codex Cloud thread follow-ups: only the machine recording it runs its codex. */
export function codexCloudHere(thread: ThreadSummary | undefined): boolean {
  return thread?.cloud_agent === 'codex' && !hosted() && thread.location === 'here' && !thread.machine
}

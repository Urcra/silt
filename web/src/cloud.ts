// Which cloud a new thread starts in, and starting it there (ADR 0040,
// ADR 0216, ADR 0218).

import { api, type CloudLaunch, type ThreadSummary } from './api'
import { hosted } from './served'

/** Whose cloud a new thread starts in; for Antigravity, which of its remote projects; for Codex, which saved environment. */
export type CloudChoice = {
  on: 'claude' | 'antigravity' | 'codex'
  project: 'default' | 'new' | 'named'
  name: string
  /** A saved Codex Cloud environment's id; empty for the one Codex maps from the clone's GitHub origin. */
  environment: string
}

export const NO_CLOUD_CHOICE: CloudChoice = {
  on: 'claude',
  project: 'default',
  name: '',
  environment: '',
}

export const AGENT_NAME: Record<CloudLaunch['agent'], string> = {
  claude: 'Claude Code',
  antigravity: 'Antigravity',
  codex: 'Codex',
}

/** What starting in the cloud does, said under the composer. */
export function cloudSays(choice: CloudChoice): string {
  if (choice.on === 'antigravity')
    return "Runs your own agy --remote-agent with your Google sign-in, in Antigravity's cloud. Silt shows the launch and how to continue it, but can't record it yet."
  if (choice.on === 'codex')
    return "Runs codex exec --cloud from the project's GitHub remote, or the environment you name, with your own ChatGPT sign-in. It records into a thread here; its changes come back as the branch it pushes."
  return "Runs claude --cloud from the project's GitHub remote with your own sign-in; it records into a thread here."
}

/** Starts the task in the cloud chosen. */
export function cloudStart(choice: CloudChoice, clone: string, task: string): Promise<CloudLaunch> {
  if (choice.on === 'claude') return api.cloudStart(clone, task)
  if (choice.on === 'codex') return api.cloudStart(clone, task, 'codex', choice.environment.trim() || undefined)
  const named = choice.project === 'named' ? choice.name.trim() : ''
  return api.antigravityRemoteStart(clone, task, named || null, choice.project === 'new')
}

/** Whether this page can send a Codex Cloud thread follow-ups: only the machine recording it runs its codex. */
export function codexCloudHere(thread: ThreadSummary | undefined): boolean {
  return thread?.cloud_agent === 'codex' && !hosted() && thread.location === 'here' && !thread.machine
}

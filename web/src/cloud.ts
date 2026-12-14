// Which cloud a new thread starts in, and starting it there (ADR 0040,
// ADR 0216).

import { api, type CloudLaunch } from './api'

/** Whose cloud a new thread starts in, and for Antigravity, which of its remote projects. */
export type CloudChoice = {
  on: 'claude' | 'antigravity'
  project: 'default' | 'new' | 'named'
  name: string
}

export const NO_CLOUD_CHOICE: CloudChoice = {
  on: 'claude',
  project: 'default',
  name: '',
}

export const AGENT_NAME: Record<CloudLaunch['agent'], string> = {
  claude: 'Claude Code',
  antigravity: 'Antigravity',
}

/** What starting in the cloud does, said under the composer. */
export function cloudSays(choice: CloudChoice): string {
  return choice.on === 'antigravity'
    ? "Runs your own agy --remote-agent with your Google sign-in, in Antigravity's cloud. Silt shows the launch and how to continue it, but can't record it yet."
    : "Runs claude --cloud from the project's GitHub remote with your own sign-in; it records into a thread here."
}

/** Starts the task in the cloud chosen. */
export function cloudStart(choice: CloudChoice, clone: string, task: string): Promise<CloudLaunch> {
  if (choice.on === 'claude') return api.cloudStart(clone, task)
  const named = choice.project === 'named' ? choice.name.trim() : ''
  return api.antigravityRemoteStart(clone, task, named || null, choice.project === 'new')
}

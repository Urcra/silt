import type { ThreadSummary } from './api'
import { inWorkspace, useWorkspace } from './workspace'

/** Whether a thread is in the workspace this tab looks at (ADR 0032). */
export function useInWorkspace(): (thread: ThreadSummary) => boolean {
  const workspace = useWorkspace()
  return (thread) => inWorkspace(thread, workspace)
}

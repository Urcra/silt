import { useState } from 'react'
import type { WorkspaceView } from '../api'
import { McpChip } from './ThreadMcp'

export function useNewMcp(workspace: WorkspaceView | undefined) {
  const id = workspace?.workspace.id
  const [draft, setDraft] = useState<{ id?: string; choices: Record<string, boolean> }>()
  const choices = draft && draft.id === id ? draft.choices : undefined
  return {
    choices,
    reset: () => setDraft(undefined),
    chip: <McpChip workspace={workspace} choices={choices ?? {}} onChange={(choices) => setDraft({ id, choices })} />,
  }
}

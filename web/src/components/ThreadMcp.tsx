import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { api, type WorkspaceView } from '../api'
import { agentNameOk } from '../mcpServers'
import { keys } from '../query'
import { hosted } from '../served'
import { Button, Popover, Switch } from '../ui'
import { GHOST_CHIP } from './ChipSelect'

type Choices = Record<string, boolean>
type Workspace = WorkspaceView | undefined

export function ThreadMcp({
  thread,
  workspace,
  restart,
  busy,
}: {
  thread: string
  workspace: Workspace
  restart?: () => void
  busy: boolean
}) {
  const queries = useQueryClient()
  const queryKey = keys.threadMcp(thread)
  const saved = useQuery({ queryKey, queryFn: () => api.threadMcp(thread), enabled: !hosted() })
  const save = useMutation({
    mutationFn: (choices: Choices) => api.setThreadMcp(thread, choices),
    onSuccess: (choices) => queries.setQueryData(queryKey, choices),
  })
  if (!saved.data) return null
  return (
    <McpChip
      workspace={workspace}
      choices={saved.data}
      onChange={save.mutate}
      saving={save.isPending}
      error={save.error?.message}
      restart={restart}
      busy={busy}
    />
  )
}

export function McpChip({
  workspace,
  choices,
  onChange,
  saving,
  error,
  restart,
  busy,
}: {
  workspace: Workspace
  choices: Choices
  onChange: (choices: Choices) => void
  saving?: boolean
  error?: string
  restart?: () => void
  busy?: boolean
}) {
  const list = useQuery({ queryKey: keys.mcpServers, queryFn: api.mcpServers, enabled: !hosted() })
  if (hosted() || !workspace) return null
  const allowed = workspace.effective.connectors
  const servers = (list.data ?? [])
    .map((view) => view.server)
    .filter(
      (server) =>
        agentNameOk(server.name) &&
        (!allowed || allowed.includes(server.name)) &&
        (server.workspaces.includes('*') || server.workspaces.includes(workspace.workspace.id)),
    )
  if (!servers.length) return null
  const enabled = servers.filter((server) =>
    Object.hasOwn(choices, server.name) ? choices[server.name] : !server.off_by_default,
  )
  return (
    <Popover
      label="MCP servers"
      triggerLabel="MCP servers"
      triggerTitle="MCP servers for this thread"
      triggerClassName={GHOST_CHIP}
      panelClassName="w-72 p-3"
      trigger={<>MCP · {enabled.length}</>}
    >
      {(close) => (
        <div className="flex flex-col gap-2 text-sm">
          <strong>MCP servers for this thread</strong>
          <div className="max-h-60 overflow-y-auto">
            {servers.map((server) => (
              <div key={server.name} className="flex items-center justify-between gap-2 py-1">
                <span className="truncate" title={server.name}>
                  {server.name}
                </span>
                <Switch
                  label={server.name}
                  on={enabled.includes(server)}
                  disabled={saving}
                  onChange={(on) => onChange({ ...choices, [server.name]: on })}
                />
              </div>
            ))}
          </div>
          {error && <span role="alert">{error}</span>}
          {Object.keys(choices).length > 0 && (
            <Button size="sm" disabled={saving} onClick={() => onChange({})}>
              Use defaults
            </Button>
          )}
          {restart && (
            <>
              <p className="text-xs text-fg-2">
                Turning a server off blocks new calls immediately. Restart the agent to refresh its tool list.
                {busy && ' Wait for the turn to finish first.'}
              </p>
              <Button
                size="sm"
                variant="primary"
                disabled={saving || busy}
                onClick={() => {
                  close()
                  restart()
                }}
              >
                Restart agent
              </Button>
            </>
          )}
        </div>
      )}
    </Popover>
  )
}

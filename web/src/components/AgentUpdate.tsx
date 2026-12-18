import { useIsMutating, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type AgentUpdateOffer, type AgentUpdateStatus } from '../api'
import { useBackends } from '../desktop'
import { keys, message } from '../query'
import { hosted, onLan } from '../served'
import { Button, Dialog, Icon, Spinner } from '../ui'

const chip = 'inline-flex h-7 items-center gap-1 rounded-sm px-2 text-xs font-medium whitespace-nowrap max-md:min-h-11'

const clis = new Map([
  ['qudiks-acp', { name: 'Qudiks', command: 'qudiks' }],
  ['codex-acp', { name: 'Codex', command: 'codex' }],
  ['antigravity-acp', { name: 'Antigravity', command: 'agy' }],
  ['claude-acp', { name: 'Claude Code', command: 'claude' }],
])

export function useAgentUpdate(agent: string, device: string, narrow: boolean) {
  const cli = hosted() || onLan() ? undefined : clis.get(agent)
  const queryKey = keys.agentUpdate(agent)
  const installing = useIsMutating({ mutationKey: queryKey }) > 0
  const queries = useQueryClient()
  const { backends, current } = useBackends()
  const machine = backends.find((backend) => backend.id === current)?.label ?? device
  const [review, setReview] = useState<AgentUpdateOffer>()
  const install = useMutation({
    mutationKey: queryKey,
    mutationFn: api.updateAgent,
    retry: false,
    networkMode: 'always',
    onMutate: (offer) => queries.cancelQueries({ queryKey: keys.agentUpdate(offer.agent) }),
    onSuccess: (_, offer) => {
      queries.setQueryData<AgentUpdateStatus>(keys.agentUpdate(offer.agent), { state: 'current' })
    },
    onError: (_, offer) => void queries.invalidateQueries({ queryKey: keys.agentUpdate(offer.agent) }),
  })
  const status = useQuery({
    queryKey,
    queryFn: () => api.agentUpdate(agent),
    enabled: !!cli && !installing,
    networkMode: 'always',
    refetchInterval: (query) => (query.state.data?.state === 'updating' ? 1500 : false),
  })
  if (!cli) return { updating: false }

  const { name, command } = cli
  const updating = installing || (!status.isError && status.data?.state === 'updating')
  const offer = status.data?.state === 'available' ? status.data.offer : undefined
  function badge() {
    if (updating || status.isPending)
      return (
        <span className={`${chip} text-fg-2`} role="status">
          <Spinner label={`${updating ? 'Updating' : 'Checking'} ${name}`} />
          {updating ? 'Updating…' : 'Checking…'}
        </span>
      )
    if (status.isError)
      return (
        <button type="button" className={`${chip} text-fg-2 hover:bg-surface-2`} onClick={() => void status.refetch()}>
          {narrow ? 'Retry check' : 'Check failed · Retry'}
        </button>
      )
    if (offer)
      return (
        <button
          type="button"
          className={`${chip} bg-accent-tint text-accent-fg hover:bg-surface-2`}
          onClick={() => setReview(offer)}
        >
          <Icon name="reload" className="h-3.5 w-3.5" />
          {install.isError ? 'Review and retry' : !offer.installed ? 'Review update' : narrow ? 'Update' : 'Update available'}
        </button>
      )
    if (install.isSuccess)
      return (
        <span role="status" className={`${chip} bg-ok-tint text-ok`}>
          Updated to {install.data}
        </span>
      )
    return null
  }
  return {
    updating,
    badge: badge(),
    error: !updating && (install.isError ? message(install.error) : status.isError ? message(status.error) : undefined),
    dialog:
      review?.agent === agent &&
      reviewDialog(review, machine, name, command, (confirmed) => {
        setReview(undefined)
        if (confirmed) install.mutate(review)
      }),
  }
}

function reviewDialog(
  offer: AgentUpdateOffer,
  machine: string,
  name: string,
  command: string,
  close: (confirmed: boolean) => void,
) {
  return (
    <Dialog open title={`Update ${name}?`} onClose={() => close(false)}>
      <div className="grid gap-3.5 text-sm">
        <div>
          <p className="font-mono">
            {offer.installed ?? 'Unknown version'} → {offer.latest}
          </p>
          <p className="mt-1 text-xs break-all text-fg-2">
            {machine} · <code>{offer.launcher}</code>
            {offer.channel && ` · ${offer.channel}`}
          </p>
        </div>
        {!offer.installed && <p>This build reports 0.0.0. Silt can’t tell whether the latest release is newer.</p>}
        <p>
          Silt will run <code>{command} update</code> on this machine.
          {command === 'qudiks' && ' This replaces the installed copy, including any build from source.'}
          {command === 'codex' && ' Codex may also update and restart its background server.'}
        </p>
        {command === 'qudiks' && (
          <p className="rounded-sm bg-warn-tint px-3 py-2.5 text-ui">
            <strong>Qudiks will turn off approval prompts and sandboxing by default.</strong> This also affects runs outside Silt.
            Silt still applies your workspace rules.
          </p>
        )}
        <p className="text-xs text-fg-2">
          Silt won’t restart running agents.{' '}
          {command === 'codex' || command === 'claude'
            ? 'This updates the installed CLI. The ACP adapter may run its own bundled version.'
            : 'Your next launch uses the update.'}
        </p>
        <div className="mt-1 flex justify-end gap-2">
          <Button onClick={() => close(false)}>Cancel</Button>
          <Button variant="primary" onClick={() => close(true)}>
            Update {name}
          </Button>
        </div>
      </div>
    </Dialog>
  )
}

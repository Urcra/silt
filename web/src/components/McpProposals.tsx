import { useQuery, useQueryClient } from '@tanstack/react-query'
import { useRouter } from '@tanstack/react-router'
import { type MouseEvent, type ReactNode, useState } from 'react'
import { api, type McpProposal, type ProposalState } from '../api'
import { useBackends } from '../desktop'
import { machineName } from '../elsewhere'
import {
  addServerLink,
  needsLine,
  proposalOfCall,
  proposedInCall,
  serverLink,
  settled,
  signsInWith,
  targetOf,
} from '../mcpProposals'
import { keys, message } from '../query'
import { hosted } from '../served'
import { useShortcut } from '../shortcuts'
import type { ToolStep } from '../transcript'
import { Banner, Button, Icon, Kbd, Spinner, Tag, buttonClass, cx } from '../ui'
import { StepRow } from './ToolSteps'

function useMcpProposals(thread: string) {
  return useQuery({
    queryKey: keys.mcpProposals(thread),
    queryFn: () => api.mcpProposals(thread),
    enabled: !hosted(),
  })
}

function useWorkspaceName(id: string): string {
  const workspaces = useQuery({ queryKey: keys.workspaces, queryFn: api.workspaces, enabled: !hosted() })
  return workspaces.data?.workspaces.find((view) => view.workspace.id === id)?.workspace.name ?? id
}

/** A link within the app to a place whose search parameters another view reads, such as Settings' add dialog. */
function AppLink({ href, className, children }: { href: string; className?: string; children: ReactNode }) {
  const router = useRouter()
  const go = (event: MouseEvent<HTMLAnchorElement>) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return
    event.preventDefault()
    router.history.push(href)
  }
  return (
    <a href={href} className={className} onClick={go}>
      {children}
    </a>
  )
}

/** A text link in a card, as the app's others look; on a phone, tall enough to tap. */
const LINK = 'inline-flex items-center gap-1 text-accent-fg hover:text-fg-1 max-md:min-h-11'

function Row({ term, children, prose = false }: { term: string; children: ReactNode; prose?: boolean }) {
  return (
    <>
      <dt className="text-sm text-fg-2">{term}</dt>
      <dd className={cx('m-0 min-w-0 [overflow-wrap:anywhere] text-fg-1', prose ? 'text-sm' : 'font-mono text-xs')}>
        {children}
      </dd>
    </>
  )
}

/**
 * An agent's proposal of an MCP server, waiting for the person (ADR 0224): what the server is, what it needs and why
 * the agent wants it, from Silt's own copy of the request. `restarts`: Silt runs the agent, so starts it again with the
 * server once it's added.
 */
export function McpProposalCard({ proposal, first, restarts }: { proposal: McpProposal; first: boolean; restarts: boolean }) {
  const queries = useQueryClient()
  const workspace = useWorkspaceName(proposal.workspace)
  const [error, setError] = useState<string>()
  const [sending, setSending] = useState(false)
  const [page, setPage] = useState<string>()
  const { server, needs, agent } = proposal
  const signingIn = proposal.state.state === 'signing_in'
  const oauth = needs.needs === 'o_auth'
  const provider = signsInWith(needs) ?? server.name
  const refresh = () => void queries.invalidateQueries({ queryKey: keys.mcpProposals(proposal.thread) })
  const signIn = (tab: Window | null) =>
    api.mcpSignIn(server.name).then((url) => {
      setPage(url)
      if (tab) tab.location.href = url
      else window.open(url, '_blank', 'noopener')
    })
  const answer = (accept: boolean) => {
    setError(undefined)
    setSending(true)
    // Opened now, while the click still counts, so the browser doesn't block it once the answer comes.
    const tab = accept && oauth ? window.open('about:blank', '_blank') : null
    api
      .answerMcpProposal(proposal.id, accept)
      .then(async (state) => {
        if ((state as ProposalState | null)?.state === 'signing_in') await signIn(tab)
        else tab?.close()
      })
      .catch((failure: unknown) => {
        tab?.close()
        setError(message(failure))
      })
      .finally(() => {
        setSending(false)
        refresh()
      })
  }
  useShortcut('enter', 'Add the MCP server the agent proposed', () => {
    if (first && !signingIn && !sending && !document.querySelector('dialog[open]')) answer(true)
  })
  const then = restarts
    ? `Then ${agent} restarts with its tools; the conversation stays.`
    : `It reaches ${agent} on its next start.`
  return (
    <div
      role="group"
      aria-label="MCP server"
      className="flex flex-col gap-2.5 rounded-md border border-warn bg-elevated px-3.5 py-3"
    >
      <span className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-fg-2">
        <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warn" />
        {agent} asks to add an MCP server
        <Tag tone="warn">{workspace}</Tag>
      </span>
      <div className="flex flex-col gap-2.5 rounded-md border border-line bg-bg px-3 py-2.5">
        <span className="flex min-w-0 items-center gap-2">
          <span className="truncate font-mono text-sm font-medium text-fg-1">{server.name}</span>
          <Tag tone="info">{server.url ? 'Remote' : 'Local'}</Tag>
        </span>
        <dl className="m-0 grid grid-cols-[max-content_minmax(0,1fr)] items-baseline gap-x-4 gap-y-1.5">
          <Row term="Server">{targetOf(server)}</Row>
          <Row term="Needs" prose>
            {needsLine(needs)}
          </Row>
          {proposal.why && (
            <Row term="Why" prose>
              {proposal.why}
            </Row>
          )}
        </dl>
        {signingIn && (
          <span className="flex flex-wrap items-center gap-2 text-xs text-fg-2">
            <Spinner />
            Finish signing in in your browser.
            {page ? (
              <a href={page} target="_blank" rel="noopener noreferrer" className={LINK}>
                <Icon name="external" className="h-3.5 w-3.5" />
                Open the page again
              </a>
            ) : (
              <button
                type="button"
                className={cx(LINK, 'cursor-pointer')}
                onClick={() =>
                  void signIn(window.open('about:blank', '_blank')).catch((failure: unknown) => setError(message(failure)))
                }
              >
                <Icon name="external" className="h-3.5 w-3.5" />
                Open the page again
              </button>
            )}
          </span>
        )}
      </div>
      <span className="flex flex-wrap items-center gap-1.5">
        {signingIn ? (
          <>
            <Button variant="primary" disabled>
              Waiting for {provider}…
            </Button>
            <Button disabled={sending} onClick={() => answer(false)}>
              Cancel
            </Button>
          </>
        ) : (
          <>
            <Button variant="primary" icon={oauth ? 'external' : undefined} disabled={sending} onClick={() => answer(true)}>
              {oauth ? 'Sign in and add' : 'Add'} {first && <Kbd onAccent>⏎</Kbd>}
            </Button>
            <Button disabled={sending} onClick={() => answer(false)}>
              Not now
            </Button>
          </>
        )}
        <span className="text-xs text-fg-2 max-md:basis-full md:ml-auto">{then}</span>
      </span>
      <span className="text-2xs text-fg-2">
        Shown from Silt's own copy of the request. Reads are allowed; its other tools ask until you allow them.
      </span>
      {error && <span className="text-xs text-danger">{error}</span>}
    </div>
  )
}

/** What came of a proposal, where the agent's call made it. */
export function McpProposalSettled({ proposal }: { proposal: McpProposal }) {
  const workspace = useWorkspaceName(proposal.workspace)
  const name = <b className="font-medium text-fg-1">{proposal.server.name}</b>
  const state = proposal.state
  const servers = useQuery({ queryKey: keys.mcpServers, queryFn: api.mcpServers, enabled: !hosted() && state.state === 'added' })
  const tools = servers.data?.find((view) => view.server.name === proposal.server.name)?.tools
  return (
    <div
      role="group"
      aria-label="MCP server"
      className="flex min-w-0 flex-wrap items-center gap-2 rounded-md border border-line bg-surface-1 px-3.5 py-2.5 text-xs text-fg-2"
    >
      {state.state === 'added' ? (
        <>
          <Icon name="check" className="shrink-0 text-ok" />
          <span className="min-w-0">
            Added {name} · on in {workspace}
            {tools !== undefined && tools !== null && ` · ${tools === 1 ? '1 tool' : `${tools} tools`}`}
          </span>
          <AppLink href={serverLink(proposal.server.name)} className={cx(LINK, 'ml-auto')}>
            Its page
          </AppLink>
        </>
      ) : state.state === 'declined' ? (
        <>
          <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-fg-3" />
          <span className="min-w-0">You said not now to {name}</span>
          <AppLink href={addServerLink(proposal.server.name, targetOf(proposal.server))} className={cx(LINK, 'ml-auto')}>
            Add it anyway
          </AppLink>
        </>
      ) : (
        <>
          <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-danger" />
          <span className="min-w-0">
            {name} wasn't added{state.state === 'failed' ? `: ${state.why}` : ''}
          </span>
        </>
      )}
    </div>
  )
}

/** A `silt_mcp_add` call, with what came of its proposal once the person decided. */
export function ProposedServerStep({ step, thread }: { step: ToolStep; thread: string }) {
  const proposals = useMcpProposals(thread)
  const proposal = step.call ? proposalOfCall(proposals.data ?? [], step.call) : undefined
  const proposed = step.call ? proposedInCall(step.call) : null
  const target = proposed ? (proposed.url ?? [proposed.command ?? '', ...(proposed.args ?? [])].join(' ').trim()) : ''
  return (
    <div className="flex flex-col gap-2">
      {proposed ? (
        <span className="flex min-w-0 items-center gap-1.5 font-mono text-xs text-fg-2" title={step.call?.text}>
          <Icon name="plug" className="shrink-0" />
          <span className="shrink-0">silt_mcp_add</span>
          <span className="min-w-0 truncate text-fg-3">
            {proposed.name}
            {target && ` · ${target}`}
          </span>
        </span>
      ) : (
        <StepRow step={step} />
      )}
      {proposal && settled(proposal.state) && <McpProposalSettled proposal={proposal} />}
    </div>
  )
}

/** Where Silt restarted the agent with the servers the person added from its proposals, as a line across the chat. */
export function RestartedWith({ thread, servers }: { thread: string; servers: string[] }) {
  const proposals = useMcpProposals(thread)
  const agent = proposals.data?.find((proposal) => servers.includes(proposal.server.name))?.agent ?? 'The agent'
  return (
    <div role="separator" className="flex items-center gap-2.5 py-1 text-xs text-fg-2">
      <span className="h-px flex-1 bg-line" />
      <span className="min-w-0 text-center">
        {agent} restarted with {servers.join(' and ')} · conversation kept
      </span>
      <span className="h-px flex-1 bg-line" />
    </div>
  )
}

/** The thread's proposals waiting for the person; `first` holds the ⏎ shortcut for the first. */
export function McpProposals({ thread, first, restarts }: { thread: string; first: boolean; restarts: boolean }) {
  const proposals = useMcpProposals(thread)
  const waiting = (proposals.data ?? []).filter((proposal) => !settled(proposal.state))
  return (
    <>
      {waiting.map((proposal, index) => (
        <McpProposalCard key={proposal.id} proposal={proposal} first={first && index === 0} restarts={restarts} />
      ))}
    </>
  )
}

function useMachineName(): string {
  const { backends, current } = useBackends()
  const here = backends.find((backend) => backend.id === current)
  return here ? machineName(here) : 'this machine'
}

/** Servers the thread's agent used that aren't set up on this machine, as after a handoff (ADR 0224). */
export function McpMissing({ thread }: { thread: string }) {
  const missing = useQuery({
    queryKey: keys.mcpMissing(thread),
    queryFn: () => api.mcpServersMissing(thread),
    enabled: !hosted(),
  })
  const machine = useMachineName()
  if (!missing.data?.length) return null
  return (
    <div className="flex flex-col gap-2 pt-3">
      {missing.data.map((server) => (
        <Banner key={server.name} tone="warn">
          <span className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
            <span className="min-w-0 flex-1">
              This thread's agent used <code className="font-mono text-xs">{server.name}</code>, which isn't set up on{' '}
              <b className="font-medium">{machine}</b>. Its tools are missing here until you add it.
            </span>
            <AppLink href={addServerLink(server.name, server.target)} className={buttonClass('primary', 'sm')}>
              Add {server.name}
            </AppLink>
          </span>
        </Banner>
      ))}
    </div>
  )
}

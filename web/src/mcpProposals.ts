// Agents' proposals of MCP servers, and the servers a thread used that aren't set up here (ADR 0224), read from
// the daemon's views and a thread's calls alone.
import type { HistoryEntry, McpProposal, McpServer, ProbeNeeds, ProposalState } from './api.generated'
import { siltTool } from './askCall'

/** What a `silt_mcp_add` call proposed: its input, read from the call. */
export type ProposedServer = { name: string; url?: string; command?: string; args?: string[] }

export function proposedInCall(call: HistoryEntry): ProposedServer | null {
  if (siltTool(call.tool?.name ?? call.text) !== 'silt_mcp_add') return null
  const at = call.text.indexOf(' {')
  if (at < 0) return null
  try {
    const input = JSON.parse(call.text.slice(at + 1)) as Partial<ProposedServer>
    return typeof input.name === 'string' ? (input as ProposedServer) : null
  } catch {
    return null
  }
}

/** What a `silt_mcp_add` call's step says of the server: its name, and its URL or command line. */
export function proposedLine(proposed: ProposedServer): string {
  const target = proposed.url ?? [proposed.command ?? '', ...(proposed.args ?? [])].join(' ').trim()
  return target ? `${proposed.name} · ${target}` : proposed.name
}

/** The proposal a call made: the first of its name kept after it, or else the last of its name. */
export function proposalOfCall(proposals: McpProposal[], call: HistoryEntry): McpProposal | undefined {
  const proposed = proposedInCall(call)
  if (!proposed) return undefined
  const named = proposals.filter((proposal) => proposal.server.name === proposed.name)
  // Kept once its probe answered, which may be a while after the call.
  return named.find((proposal) => proposal.created_ms >= call.time_ms - 5_000) ?? named.at(-1)
}

export function settled(state: ProposalState): boolean {
  return state.state !== 'asking' && state.state !== 'signing_in'
}

/** Where a server is: its URL, or its command line. */
export function targetOf(server: Pick<McpServer, 'url' | 'command' | 'args'>): string {
  return server.url ?? [server.command ?? '', ...server.args].join(' ').trim()
}

/** Who a sign-in is with, as the person knows them: the authorization server's host, without `auth.` and the like. */
export function signsInWith(needs: ProbeNeeds): string | null {
  if (needs.needs !== 'o_auth') return null
  try {
    return new URL(needs.issuer).host.replace(/^(auth|login|accounts|oauth|id|sso|www)\./, '')
  } catch {
    return needs.issuer || null
  }
}

/** What a server needs before an agent can use it, as the card says. */
export function needsLine(needs: ProbeNeeds): string {
  switch (needs.needs) {
    case 'o_auth':
      return `signing in with ${signsInWith(needs) ?? 'its service'}, in your browser`
    case 'token':
      return "a token, kept in this computer's keyring"
    case 'nothing':
      return 'nothing more'
  }
}

/** Settings' dialog for adding a server, filled in with it. */
export function addServerLink(name: string, target: string | null | undefined): string {
  const search = new URLSearchParams({ add: name })
  if (target) search.set('target', target)
  return `/settings/plugins?${search.toString()}`
}

/**
 * The servers Silt restarted the agent with, from the notice it resumed the agent with once they were added
 * (`resume_note` in the daemon's `mcp_proposals.rs`), or null for any other notice.
 */
export function restartedWith(notice: string): string[] | null {
  const match = /^The person added the MCP servers? you proposed, (.+?): their tools are now yours/.exec(notice)
  return match ? match[1].split(' and ') : null
}

/** A server's own page in Settings. */
export function serverLink(name: string): string {
  return `/settings/plugins/mcp?${new URLSearchParams({ name }).toString()}`
}

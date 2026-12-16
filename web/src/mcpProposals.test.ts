import { expect, test } from 'vitest'
import type { HistoryEntry, McpProposal } from './api'
import {
  addServerLink,
  needsLine,
  proposalOfCall,
  proposedInCall,
  proposedLine,
  restartedWith,
  signsInWith,
  targetOf,
} from './mcpProposals'

test('a proposed server is named with its URL or command line', () => {
  expect(proposedLine({ name: 'linear', url: 'https://mcp.linear.app/mcp' })).toBe('linear · https://mcp.linear.app/mcp')
  expect(proposedLine({ name: 'fetch', command: 'uvx', args: ['mcp-server-fetch'] })).toBe('fetch · uvx mcp-server-fetch')
  expect(proposedLine({ name: 'bare' })).toBe('bare')
})

test('the notice Silt resumes an agent with after adding servers names them, and no other notice does', () => {
  expect(
    restartedWith(
      "The person added the MCP server you proposed, elevenlabs: their tools are now yours, elevenlabs's as mcp__elevenlabs__<tool>. You were restarted for this; carry on where you left off.",
    ),
  ).toEqual(['elevenlabs'])
  expect(
    restartedWith(
      "The person added the MCP servers you proposed, a and b: their tools are now yours, a's as mcp__a__<tool>, b's as mcp__b__<tool>.",
    ),
  ).toEqual(['a', 'b'])
  expect(restartedWith('The person gave you the folder /data.')).toBeNull()
})

function call(text: string, time_ms = 1_000): HistoryEntry {
  const name = text.split(' ')[0]
  return {
    index: 0,
    thread: 't1',
    origin: 'own',
    kind: 'tool_call',
    text,
    time_ms,
    rewound: false,
    tool: { id: 'c1', name, kind: 'other', subject: null, detail: null, subagent: null, questions: [] },
  } as unknown as HistoryEntry
}

function proposal(id: number, name: string, created_ms: number): McpProposal {
  return {
    id,
    thread: 't1',
    agent: 'agy',
    workspace: 'personal',
    server: {
      name,
      url: `https://${name}.example/mcp`,
      command: null,
      args: [],
      header_env: {},
      header_secret: [],
      pass_env: [],
      pages: {},
      workspaces: [],
      rules: {},
      oauth: null,
      sandboxed: false,
      hosts: [],
    },
    why: '',
    needs: { needs: 'nothing' },
    state: { state: 'declined' },
    created_ms,
  }
}

test('a silt_mcp_add call names the server it proposed, under any of its agents’ names for it', () => {
  const input = '{"name":"elevenlabs","url":"https://api.elevenlabs.io/v1/mcp","why":"music"}'
  expect(proposedInCall(call(`mcp__silt__silt_mcp_add ${input}`))?.name).toBe('elevenlabs')
  expect(proposedInCall(call(`silt_mcp_add ${input}`))?.url).toBe('https://api.elevenlabs.io/v1/mcp')
  expect(proposedInCall(call('mcp__silt__silt_ask {"prompt":"x"}'))).toBeNull()
  expect(proposedInCall(call('silt_mcp_add {not json'))).toBeNull()
})

test('a call is shown with the proposal it made, kept once its probe answered', () => {
  const asked = call('silt_mcp_add {"name":"a","url":"https://a.example/mcp"}', 10_000)
  const earlier = proposal(1, 'a', 2_000)
  const made = proposal(2, 'a', 12_000)
  expect(proposalOfCall([earlier, made, proposal(3, 'b', 11_000)], asked)?.id).toBe(2)
  expect(proposalOfCall([earlier], asked)?.id, 'checking back on an earlier one').toBe(1)
  expect(proposalOfCall([], asked)).toBeUndefined()
})

test('what a server needs reads as the card says it', () => {
  const oauth = { needs: 'o_auth' as const, issuer: 'https://auth.elevenlabs.io', scopes: [] }
  expect(signsInWith(oauth)).toBe('elevenlabs.io')
  expect(needsLine(oauth)).toBe('signing in with elevenlabs.io, in your browser')
  expect(needsLine({ needs: 'token' })).toContain('keyring')
  expect(needsLine({ needs: 'nothing' })).toBe('nothing more')
})

test('adding a server from the chat opens Settings’ dialog filled in with it', () => {
  expect(addServerLink('eleven labs', 'https://x.example/mcp?a=1')).toBe(
    '/settings/plugins?add=eleven+labs&target=https%3A%2F%2Fx.example%2Fmcp%3Fa%3D1',
  )
  expect(addServerLink('x', null)).toBe('/settings/plugins?add=x')
  expect(targetOf({ url: null, command: 'uvx', args: ['blender-mcp'] })).toBe('uvx blender-mcp')
})

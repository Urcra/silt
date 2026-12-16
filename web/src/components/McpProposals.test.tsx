import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, expect, test, vi } from 'vitest'
import type { McpProposal } from '../api'
import { McpProposalCard } from './McpProposals'

const PROPOSAL: McpProposal = {
  id: 4,
  thread: 't1',
  agent: 'agy',
  workspace: 'personal',
  server: {
    name: 'elevenlabs',
    url: 'https://api.elevenlabs.io/v1/mcp',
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
  why: 'To generate music at the MCP discount.',
  needs: { needs: 'o_auth', issuer: 'https://auth.elevenlabs.io', scopes: [] },
  state: { state: 'asking' },
  created_ms: 0,
}

let asked: { url: string; body: unknown }[] = []

beforeEach(() => {
  asked = []
  vi.stubGlobal(
    'fetch',
    vi.fn(async (url: string, init?: RequestInit) => {
      asked.push({ url, body: init?.body ? JSON.parse(String(init.body)) : null })
      const data = url.endsWith('/sign-in')
        ? 'https://auth.elevenlabs.io/authorize'
        : url.includes('/api/mcp-proposals/')
          ? { state: 'signing_in' }
          : url.endsWith('/api/workspaces')
            ? {
                default: 'personal',
                saved: true,
                workspaces: [{ workspace: { id: 'personal', name: 'Personal' } }],
                backends: [],
              }
            : []
      return new Response(JSON.stringify(data), { status: 200, headers: { 'Content-Type': 'application/json' } })
    }),
  )
  vi.stubGlobal(
    'open',
    vi.fn(() => null),
  )
})

afterEach(() => {
  cleanup()
  vi.unstubAllGlobals()
})

function show(proposal: McpProposal, restarts = true) {
  render(
    <QueryClientProvider client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}>
      <McpProposalCard proposal={proposal} first restarts={restarts} />
    </QueryClientProvider>,
  )
}

test('the card shows the server, what it needs and why the agent wants it', () => {
  show(PROPOSAL)
  expect(screen.getByText('agy asks to add an MCP server')).toBeTruthy()
  expect(screen.getByText('https://api.elevenlabs.io/v1/mcp')).toBeTruthy()
  expect(screen.getByText('signing in with elevenlabs.io, in your browser')).toBeTruthy()
  expect(screen.getByText('To generate music at the MCP discount.')).toBeTruthy()
  expect(screen.getByText('Then agy restarts with its tools; the conversation stays.')).toBeTruthy()
  expect(screen.getByRole('button', { name: /Sign in and add/ })).toBeTruthy()
})

test('the card names the workspace the server would be on in', async () => {
  show(PROPOSAL)
  expect(await screen.findByText('Personal')).toBeTruthy()
})

test('signing in and adding answers yes, then opens the sign-in page', async () => {
  show(PROPOSAL)
  fireEvent.click(screen.getByRole('button', { name: /Sign in and add/ }))
  await waitFor(() => expect(asked.some((call) => call.url.endsWith('/api/mcp-servers/elevenlabs/sign-in'))).toBe(true))
  expect(asked.find((call) => call.url.endsWith('/api/mcp-proposals/4'))?.body).toEqual({ accept: true })
  expect(window.open).toHaveBeenCalledWith('https://auth.elevenlabs.io/authorize', '_blank', 'noopener')
})

test('not now answers no, and a server needing nothing is simply added', async () => {
  show({ ...PROPOSAL, needs: { needs: 'nothing' } }, false)
  expect(screen.getByRole('button', { name: /^Add/ })).toBeTruthy()
  expect(screen.getByText('It reaches agy on its next start.')).toBeTruthy()
  fireEvent.click(screen.getByRole('button', { name: 'Not now' }))
  await waitFor(() => expect(asked.find((call) => call.url.endsWith('/api/mcp-proposals/4'))?.body).toEqual({ accept: false }))
})

test('while signing in, the person can open the page again or cancel', () => {
  show({ ...PROPOSAL, state: { state: 'signing_in' } })
  expect(screen.getByRole('button', { name: 'Waiting for elevenlabs.io…' })).toHaveProperty('disabled', true)
  expect(screen.getByText('Open the page again')).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Cancel' })).toBeTruthy()
})

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { api, type McpServerView, type WorkspaceView } from '../api'
import { ThreadMcp } from './ThreadMcp'
import { useNewMcp } from './useNewMcp'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

const workspace = { workspace: { id: 'personal' }, effective: { connectors: ['orca', 'docs', 'work'] } } as WorkspaceView

function New() {
  const draft = useNewMcp(workspace)
  return (
    <>
      {draft.chip}
      <output>{JSON.stringify(draft.choices)}</output>
    </>
  )
}

async function open(existing = false) {
  vi.spyOn(api, 'mcpServers').mockResolvedValue(
    ['orca', 'docs', 'work', 'blocked'].map(
      (name) =>
        ({
          server: { name, workspaces: [name === 'work' ? 'work' : '*'], off_by_default: name === 'orca' },
        }) as unknown as McpServerView,
    ),
  )
  vi.spyOn(api, 'threadMcp').mockResolvedValue({ orca: true })
  render(
    <QueryClientProvider client={new QueryClient()}>
      {existing ? <ThreadMcp thread="print" workspace={workspace} busy={false} /> : <New />}
    </QueryClientProvider>,
  )
  fireEvent.click(await screen.findByRole('button', { name: 'MCP servers' }))
}

test('a new thread only overrides servers the person changes', async () => {
  await open()
  expect(screen.getAllByRole('switch')).toHaveLength(2)
  const orca = screen.getByRole('switch', { name: 'orca' })
  expect(orca.getAttribute('aria-checked')).toBe('false')
  fireEvent.click(orca)
  expect(screen.getByRole('status').textContent).toBe('{"orca":true}')
  fireEvent.click(screen.getByText('Use defaults'))
  expect(orca.getAttribute('aria-checked')).toBe('false')
})

test('an existing thread preserves earlier overrides when disabling another server', async () => {
  const save = vi.spyOn(api, 'setThreadMcp').mockImplementation(async (_, choices) => choices)
  await open(true)
  fireEvent.click(screen.getByRole('switch', { name: 'docs' }))
  await waitFor(() => expect(save).toHaveBeenCalledWith('print', { orca: true, docs: false }))
})

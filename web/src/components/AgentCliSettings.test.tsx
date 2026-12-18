import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { api, type AgentCliSettingsView } from '../api'
import { AgentCliSettings } from './AgentCliSettings'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

const VIEW: AgentCliSettingsView = {
  agents: [
    {
      agent: 'claude-acp',
      name: 'Claude Code',
      cli: 'claude',
      source: 'bundled',
      has_bundled: true,
      min_checked: '2.1.327',
      max_checked: '2.1.328',
      installed_path: '/home/alice/.local/bin/claude',
      version_state: { kind: 'above_max', version: '2.1.350', max: '2.1.328' },
    },
    {
      agent: 'codex-acp',
      name: 'Codex',
      cli: 'codex',
      source: 'installed',
      has_bundled: true,
      min_checked: '0.166.0',
      max_checked: '0.166.0',
      installed_path: '/home/alice/.local/bin/codex',
      version_state: { kind: 'below_min', version: '0.150.0', min: '0.166.0' },
    },
    {
      agent: 'qudiks-acp',
      name: 'Qudiks',
      cli: 'qudiks',
      source: 'installed',
      has_bundled: false,
      min_checked: '0.0.15',
      max_checked: '0.0.15',
      installed_path: '/home/alice/.cargo/bin/qudiks',
      version_state: { kind: 'checked', version: '0.0.15' },
    },
  ],
}

test('AgentCliSettings renders ranges, version states, and saves source changes', async () => {
  vi.spyOn(api, 'agentClis').mockResolvedValue(VIEW)
  const setSpy = vi.spyOn(api, 'setAgentCliSource').mockResolvedValue(undefined)
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  render(
    <QueryClientProvider client={client}>
      <AgentCliSettings />
    </QueryClientProvider>,
  )
  await waitFor(() => expect(screen.getByText('Claude Code')).toBeInTheDocument())
  expect(screen.getByText(/checked 2\.1\.327–2\.1\.328/)).toBeInTheDocument()
  expect(screen.getByText(/not checked by Silt yet/)).toBeInTheDocument()
  expect(screen.getByText(/below minimum 0\.166\.0/)).toBeInTheDocument()
  expect(screen.getByText('Installed only')).toBeInTheDocument()

  const claudeGroup = screen.getByRole('radiogroup', { name: 'Claude Code CLI source' })
  const installedRadio = claudeGroup.querySelector('[role="radio"]:last-child') as HTMLButtonElement
  fireEvent.click(installedRadio)
  await waitFor(() => expect(setSpy).toHaveBeenCalledWith('claude-acp', 'installed'))
})

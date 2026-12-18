import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import { api, type UpdateView } from '../api'
import { keys } from '../query'
import { UpdatesSettings } from './Updates'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

function show(custom: boolean) {
  const branch = custom ? 'personal' : 'main'
  const view: UpdateView = {
    build: { version: '0.0.1', channel: 'dev', commit: '1234567', branch, dirty: false, source: '/src/silt' },
    update_source: {
      repository: custom ? 'example/silt' : 'Urcra/silt',
      branch,
      enabled: true,
      custom,
      overridden: custom,
      divergence: custom ? { ahead: 1, behind: 12 } : null,
    },
    availability: { kind: 'up_to_date' },
    checked_ms: 0,
    checking: false,
    run: null,
    output: [],
    output_path: '',
    relaunch: false,
  }
  const client = new QueryClient({ defaultOptions: { queries: { staleTime: Infinity } } })
  client.setQueryData(keys.update, view)
  vi.spyOn(api, 'update').mockResolvedValue(view)
  render(
    <QueryClientProvider client={client}>
      <UpdatesSettings />
    </QueryClientProvider>,
  )
}

test('main has no toggle or comparison', () => {
  show(false)
  expect(screen.getByText('Urcra/silt')).toBeTruthy()
  expect(screen.queryByRole('switch')).toBeNull()
  expect(screen.queryByText('Upstream')).toBeNull()
})

test('the installation can be current while the fork is behind', () => {
  const save = vi.spyOn(api, 'setUpdateBranch').mockResolvedValue(null)
  show(true)
  expect(screen.getByText(/Up to date with/)).toBeTruthy()
  expect(screen.getByText(/1 commit ahead/)).toBeTruthy()
  expect(screen.getByText(/12 commits behind/)).toBeTruthy()
  expect(screen.getByRole('link', { name: 'View differences' }).getAttribute('href')).toBe(
    'https://github.com/Urcra/silt/compare/main...example:personal',
  )
  fireEvent.click(screen.getByRole('switch'))
  expect(save).toHaveBeenCalledWith(false)
})

test('editing checks the requested source and keeps the form open on failure', async () => {
  const save = vi.spyOn(api, 'setUpdateSource').mockRejectedValue(new Error('Branch missing'))
  show(false)
  fireEvent.click(screen.getByRole('button', { name: 'Edit source' }))
  fireEvent.change(screen.getByLabelText('Repository'), { target: { value: 'other/silt' } })
  fireEvent.change(screen.getByLabelText('Branch'), { target: { value: 'my/fixes' } })
  fireEvent.click(screen.getByRole('button', { name: 'Save source' }))
  expect(await screen.findByRole('alert')).toHaveTextContent('Branch missing')
  expect(save).toHaveBeenCalledWith({ repository: 'other/silt', branch: 'my/fixes' })
  fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))
  expect(screen.getByText('Urcra/silt')).toBeTruthy()
})

test('restoring Git tracking clears only the update override', () => {
  const save = vi.spyOn(api, 'setUpdateSource').mockResolvedValue(null)
  show(true)
  fireEvent.click(screen.getByRole('button', { name: 'Edit source' }))
  fireEvent.click(screen.getByRole('button', { name: 'Use Git tracking' }))
  expect(save).toHaveBeenCalledWith(null)
})

test('restart waits for working agents', () => {
  const restart = vi.spyOn(api, 'restartDaemon').mockResolvedValue(null)
  show(true)
  fireEvent.click(screen.getByRole('button', { name: 'Restart daemon' }))
  expect(restart).toHaveBeenCalledWith(false)
})

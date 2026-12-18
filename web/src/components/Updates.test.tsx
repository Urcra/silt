import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import * as desktop from '../desktop'
import { api, type DaemonView, type UpdateView } from '../api'
import { keys } from '../query'
import { UpdatesSettings } from './Updates'

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

function show(custom: boolean, relaunch = false) {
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
    relaunch,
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

const daemon: DaemonView = {
  version: 'dev 1234567',
  started_ms: 100,
  working: 1,
  restart_waiting: false,
  replaced: false,
  installed: null,
  exe: null,
  log: '',
}

test('a queued restart waits for agents and cannot be requested twice', async () => {
  vi.spyOn(api, 'daemon')
    .mockResolvedValueOnce(daemon)
    .mockResolvedValue({ ...daemon, restart_waiting: true })
  const restart = vi.spyOn(api, 'restartDaemon').mockResolvedValue(null)
  show(true)
  const button = screen.getByRole('button', { name: 'Restart daemon' })
  fireEvent.click(button)
  expect(await screen.findByText(/Restart queued/)).toBeTruthy()
  expect(button).toBeDisabled()
  expect(restart).toHaveBeenCalledWith(false)
  expect(screen.queryByText(/Daemon restarted/)).toBeNull()
})

test('restart is confirmed by a new daemon start time and refreshes Updates', async () => {
  vi.spyOn(api, 'daemon')
    .mockResolvedValueOnce(daemon)
    .mockResolvedValue({ ...daemon, started_ms: 200, version: 'dev abcdef0' })
  vi.spyOn(api, 'restartDaemon').mockResolvedValue(null)
  show(true)
  fireEvent.click(screen.getByRole('button', { name: 'Restart daemon' }))
  expect(await screen.findByText('Daemon restarted on dev abcdef0.')).toBeTruthy()
  expect(api.update).toHaveBeenCalled()
})

test('an outdated desktop can relaunch independently of a daemon restart', () => {
  const relaunch = vi.spyOn(desktop, 'relaunchDesktop').mockImplementation(() => {})
  show(true, true)
  fireEvent.click(screen.getByRole('button', { name: 'Relaunch desktop' }))
  expect(relaunch).toHaveBeenCalledOnce()
})

test('a refused restart stays visible and allows another attempt', async () => {
  vi.spyOn(api, 'daemon').mockResolvedValue(daemon)
  vi.spyOn(api, 'restartDaemon').mockRejectedValue(new Error('Restart refused'))
  show(true)
  const button = screen.getByRole('button', { name: 'Restart daemon' })
  fireEvent.click(button)
  expect(await screen.findByRole('alert')).toHaveTextContent('Restart refused')
  expect(button).toBeEnabled()
  expect(screen.queryByText(/Daemon restarted/)).toBeNull()
})

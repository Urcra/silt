import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, test, vi } from 'vitest'
import type { ThreadSummary } from '../api'
import { allLabelOptions, matchesLabelFilters } from '../threadLabels'
import { LabelFilterPopover, ThreadLabelChips } from './ThreadLabels'

afterEach(cleanup)

test('matchesLabelFilters enforces AND across key=value and key-only filters', () => {
  const labels = { origin: 'nuc-triage', key: 'qbittorrent' }
  expect(matchesLabelFilters(labels, [])).toBe(true)
  expect(matchesLabelFilters(labels, ['origin=nuc-triage'])).toBe(true)
  expect(matchesLabelFilters(labels, ['origin'])).toBe(true)
  expect(matchesLabelFilters(labels, ['origin=nuc-triage', 'key=qbittorrent'])).toBe(true)
  expect(matchesLabelFilters(labels, ['origin=nuc-triage', 'key=storage'])).toBe(false)
  expect(matchesLabelFilters(undefined, ['origin'])).toBe(false)
})

test('allLabelOptions counts and sorts distinct key=value pairs', () => {
  const stub = (labels?: Record<string, string>) => ({ labels }) as ThreadSummary
  const options = allLabelOptions([
    stub({ origin: 'nuc-triage', key: 'qbittorrent' }),
    stub({ origin: 'nuc-triage', key: 'storage' }),
    stub({ origin: 'nuc-watcher' }),
    stub(undefined),
  ])
  expect(options).toEqual([
    { spec: 'key=qbittorrent', key: 'key', value: 'qbittorrent', count: 1 },
    { spec: 'key=storage', key: 'key', value: 'storage', count: 1 },
    { spec: 'origin=nuc-triage', key: 'origin', value: 'nuc-triage', count: 2 },
    { spec: 'origin=nuc-watcher', key: 'origin', value: 'nuc-watcher', count: 1 },
  ])
})

test('ThreadLabelChips limits visible chips, shows overflow count, and toggles filter on click', () => {
  const onToggle = vi.fn()
  const onParent = vi.fn()
  render(
    <div onClick={onParent}>
      <ThreadLabelChips labels={{ a: '1', b: '2', c: '3', d: '4' }} limit={2} active={['a=1']} onToggle={onToggle} />
    </div>,
  )
  const first = screen.getByRole('button', { name: 'Filter by label a=1' })
  expect(first.getAttribute('aria-pressed')).toBe('true')
  expect(screen.getByRole('button', { name: 'Filter by label b=2' }).getAttribute('aria-pressed')).toBe('false')
  expect(screen.getByText('+2').getAttribute('title')).toBe('a=1, b=2, c=3, d=4')

  fireEvent.click(first)
  expect(onToggle).toHaveBeenCalledWith('a=1')
  expect(onParent).not.toHaveBeenCalled()
})

test('LabelFilterPopover lists options, submits custom filters, and clears active ones', () => {
  const onToggle = vi.fn()
  const onAdd = vi.fn()
  const onClear = vi.fn()
  render(
    <LabelFilterPopover
      options={[{ spec: 'origin=nuc-triage', key: 'origin', value: 'nuc-triage', count: 3 }]}
      selected={['origin=nuc-triage']}
      onToggle={onToggle}
      onAdd={onAdd}
      onClear={onClear}
    />,
  )
  fireEvent.click(screen.getByRole('button', { name: 'Label filter: origin=nuc-triage' }))
  fireEvent.click(screen.getByRole('option', { name: /origin=nuc-triage/ }))
  expect(onToggle).toHaveBeenCalledWith('origin=nuc-triage')

  const input = screen.getByLabelText('Filter or add label')
  fireEvent.change(input, { target: { value: 'key=storage' } })
  fireEvent.submit(input.closest('form')!)
  expect(onAdd).toHaveBeenCalledWith('key=storage')

  fireEvent.click(screen.getByRole('button', { name: 'Label filter: origin=nuc-triage' }))
  fireEvent.click(screen.getByRole('button', { name: 'Clear labels' }))
  expect(onClear).toHaveBeenCalledOnce()
})

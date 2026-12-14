import { fireEvent, render, screen } from '@testing-library/react'
import { expect, test } from 'vitest'
import { Fold } from './Fold'

test('a fold draws what it folds only while open', () => {
  const { container } = render(
    <Fold summary={<summary>Worked for 3m</summary>}>
      <p>a step</p>
    </Fold>,
  )
  expect(screen.queryByText('a step')).toBeNull()
  const details = container.querySelector('details')!
  details.open = true
  fireEvent(details, new Event('toggle'))
  expect(screen.getByText('a step')).toBeTruthy()
  details.open = false
  fireEvent(details, new Event('toggle'))
  expect(screen.queryByText('a step')).toBeNull()
})

test('a fold opened to start with draws it at once', () => {
  render(
    <Fold open summary={<summary>Thought</summary>}>
      <p>a thought</p>
    </Fold>,
  )
  expect(screen.getByText('a thought')).toBeTruthy()
})

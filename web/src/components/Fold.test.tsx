import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, test } from 'vitest'
import { Fold } from './Fold'

afterEach(cleanup)

test("a fold draws what it holds only once it's opened, and keeps it", () => {
  const { container } = render(
    <Fold summary={<summary>Worked</summary>}>
      <p>inside</p>
    </Fold>,
  )
  expect(screen.queryByText('inside')).toBeNull()
  const details = container.querySelector('details')!
  details.open = true
  fireEvent(details, new Event('toggle'))
  expect(screen.getByText('inside')).toBeInTheDocument()
  details.open = false
  fireEvent(details, new Event('toggle'))
  expect(screen.getByText('inside')).toBeInTheDocument()
})

test('a fold open from the start draws what it holds at once', () => {
  render(
    <Fold open summary={<summary>Thought</summary>}>
      <p>inside</p>
    </Fold>,
  )
  expect(screen.getByText('inside')).toBeInTheDocument()
})

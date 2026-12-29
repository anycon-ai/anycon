import { render, screen } from '@testing-library/react'
import { expect, it } from 'vitest'
import { RowLineParts } from './RowLineParts'

it('renders separate separators and leaves the accessible sentence to the caller', () => {
  const { container } = render(
    <button>
      <RowLineParts parts={['State', 'Dispatches', 'Flow']} />
      <span className="sr-only">The flow is running with two dispatches used.</span>
    </button>,
  )
  const visible = container.querySelector('[aria-hidden="true"]')!
  const parts = [...visible.querySelectorAll('[data-row-line-part]')]
  const separators = [...visible.querySelectorAll('[data-row-line-separator]')]

  expect(parts.map((part) => part.textContent)).toEqual(['State', 'Dispatches', 'Flow'])
  expect(separators.map((separator) => separator.textContent)).toEqual([' · ', ' · ', ' · '])
  parts.forEach((part, index) => {
    expect(part.previousElementSibling).toBe(separators[index])
    expect(separators[index]?.closest('[aria-hidden="true"]')).toBe(visible)
  })
  expect(screen.getByRole('button')).toHaveAccessibleName('The flow is running with two dispatches used.')
})

import { useState } from 'react'
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { Disclosure } from './Disclosure'

describe('Disclosure', () => {
  it('is a button with aria-expanded and aria-controls; the content shows only when open', async () => {
    const user = userEvent.setup()
    render(<Disclosure title="More" data-testid="d">body text</Disclosure>)
    const button = screen.getByRole('button', { name: 'More' })
    expect(button).toBe(screen.getByTestId('d'))
    expect(button).toHaveAttribute('aria-expanded', 'false')
    expect(button).toHaveAttribute('data-state', 'closed')
    expect(screen.queryByText('body text')).toBeNull()
    await user.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'true')
    const region = screen.getByText('body text')
    expect(button.getAttribute('aria-controls')).toBe(region.id)
    await user.click(button)
    expect(screen.queryByText('body text')).toBeNull()
  })

  it('toggles with Enter and Space', async () => {
    const user = userEvent.setup()
    render(<Disclosure title="More">body text</Disclosure>)
    const button = screen.getByRole('button', { name: 'More' })
    button.focus()
    await user.keyboard('{Enter}')
    expect(button).toHaveAttribute('aria-expanded', 'true')
    await user.keyboard(' ')
    expect(button).toHaveAttribute('aria-expanded', 'false')
  })

  it('the chevron comes before the title and turns when open', async () => {
    const user = userEvent.setup()
    render(<Disclosure title="More">body</Disclosure>)
    const button = screen.getByRole('button', { name: 'More' })
    const chevron = button.firstElementChild!
    expect(chevron.tagName.toLowerCase()).toBe('svg')
    expect(chevron).toHaveAttribute('aria-hidden', 'true')
    expect(chevron.getAttribute('class')).toContain('group-data-[state=open]/disclosure:rotate-90')
    expect(chevron.getAttribute('class')).toContain('transition-transform')
    await user.click(button)
    expect(button).toHaveAttribute('data-state', 'open')
  })

  it('can be controlled, and keeps a form mounted while closed when asked to', async () => {
    const user = userEvent.setup()
    function Controlled() {
      const [open, setOpen] = useState(true)
      return (
        <Disclosure title="Filters" open={open} onOpenChange={setOpen} keepMounted>
          <input aria-label="Account" />
        </Disclosure>
      )
    }
    render(<Controlled />)
    await user.type(screen.getByRole('textbox', { name: 'Account' }), 'a1')
    await user.click(screen.getByRole('button', { name: 'Filters' }))
    expect(screen.getByRole('textbox', { name: 'Account', hidden: true })).not.toBeVisible()
    await user.click(screen.getByRole('button', { name: 'Filters' }))
    expect(screen.getByRole('textbox', { name: 'Account' })).toHaveValue('a1')
  })

  it('disabled: the button cannot be pressed and nothing opens', async () => {
    const user = userEvent.setup()
    render(<Disclosure title="Thinking" disabled>body</Disclosure>)
    const button = screen.getByRole('button', { name: 'Thinking' })
    expect(button).toBeDisabled()
    await user.click(button)
    expect(button).toHaveAttribute('aria-expanded', 'false')
  })

  it('can sit inside a heading', () => {
    render(<Disclosure title="Closed" heading="h2">rows</Disclosure>)
    expect(screen.getByRole('heading', { level: 2, name: 'Closed' })).toContainElement(screen.getByRole('button', { name: 'Closed' }))
  })
})

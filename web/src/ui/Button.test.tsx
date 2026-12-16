import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'
import { Button, buttonClass } from './Button'

describe('Button', () => {
  it('while loading it stays focusable and in place: aria-disabled + aria-busy, not the disabled attribute', async () => {
    const onClick = vi.fn()
    function Saving() {
      const [loading, setLoading] = useState(false)
      return (
        <Button
          loading={loading}
          onClick={() => {
            onClick()
            setLoading(true)
          }}
        >
          Save
        </Button>
      )
    }
    const user = userEvent.setup()
    render(<Saving />)
    const button = screen.getByRole('button', { name: 'Save' })
    button.focus()
    await user.keyboard('{Enter}')
    expect(onClick).toHaveBeenCalledTimes(1)
    // 焦点还在按钮上，没有掉回 <body>
    expect(button).toHaveFocus()
    expect(button).not.toBeDisabled()
    expect(button).toHaveAttribute('aria-disabled', 'true')
    expect(button).toHaveAttribute('aria-busy', 'true')
    // 加载中再点、再按都不会触发
    await user.keyboard('{Enter}')
    await user.click(button)
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('a loading submit button does not submit its form again', () => {
    const onSubmit = vi.fn((e: { preventDefault: () => void }) => e.preventDefault())
    render(
      <form onSubmit={onSubmit}>
        <Button type="submit" loading>
          Send
        </Button>
      </form>,
    )
    fireEvent.click(screen.getByRole('button', { name: 'Send' }))
    expect(onSubmit).not.toHaveBeenCalled()
  })

  it('an explicitly disabled button is still disabled, loading or not', () => {
    render(
      <Button disabled loading>
        Wait
      </Button>,
    )
    const button = screen.getByRole('button', { name: 'Wait' })
    expect(button).toBeDisabled()
    expect(button).not.toHaveAttribute('aria-disabled')
  })

  it('has press feedback only while it can be pressed', () => {
    const { rerender } = render(<Button variant="ghost">Go</Button>)
    expect(screen.getByRole('button', { name: 'Go' }).className).toMatch(/\bactive:/)
    rerender(
      <Button variant="ghost" loading>
        Go
      </Button>,
    )
    expect(screen.getByRole('button', { name: 'Go' }).className).not.toMatch(/\bactive:/)
  })

  it('buttonClass gives a link the same look as the button, press feedback included', () => {
    render(
      <>
        <Button variant="primary" size="lg">
          Same
        </Button>
        <a href="/x" className={buttonClass('primary', 'lg')}>
          Link
        </a>
      </>,
    )
    expect(screen.getByRole('link', { name: 'Link' }).className).toBe(screen.getByRole('button', { name: 'Same' }).className)
    expect(buttonClass()).toBe(buttonClass('secondary', 'md'))
  })

  it('the caller\'s className wins over the base classes of the same kind', () => {
    render(
      <Button variant="outline" size="sm" className="h-10 rounded-full px-2 text-base">
        Round
      </Button>,
    )
    const button = screen.getByRole('button', { name: 'Round' })
    expect(button).toHaveClass('h-10', 'rounded-full', 'px-2', 'text-base')
    for (const base of ['h-control-sm', 'rounded-md', 'px-3', 'text-control-sm']) expect(button).not.toHaveClass(base)
    // 不同类的基础类不受影响
    expect(button).toHaveClass('border', 'border-border-strong', 'text-fg', 'inline-flex')
  })

  it('solid status fills use the matching -fg token, not white (white fails on the light dark-mode fills)', () => {
    render(
      <>
        <Button variant="danger">Delete</Button>
        <Button variant="success">Approve</Button>
      </>,
    )
    expect(screen.getByRole('button', { name: 'Delete' })).toHaveClass('text-danger-fg')
    expect(screen.getByRole('button', { name: 'Approve' })).toHaveClass('text-success-fg')
    expect(screen.getByRole('button', { name: 'Delete' }).className).not.toMatch(/text-white/)
  })
})

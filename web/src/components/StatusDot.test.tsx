// 会话状态不只靠颜色（DESIGN.md）：每种状态有自己的形状，出错和未读小红点分得开。
import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { SessionStatus } from '@/protocol'
import { SessionDot, SessionStatusIcon, UnreadDot } from './StatusDot'

const shapeOf = (status: SessionStatus): string | null => render(<SessionStatusIcon status={status} />).container.firstElementChild!.getAttribute('data-shape')

describe('SessionStatusIcon', () => {
  it('gives the states that need attention their own shapes; resting states are a dot or a ring', () => {
    expect(shapeOf('error')).toBe('x')
    expect(shapeOf('waiting_permission')).toBe('alert')
    expect(shapeOf('queued')).toBe('clock')
    expect(shapeOf('interrupted')).toBe('pause')
    expect(shapeOf('ended')).toBe('ring')
    expect(shapeOf('idle')).toBe('dot')
    expect(shapeOf('running')).toBe('dot')
  })

  it('an error is not a filled red dot like “unread”, and the shapes stay out of the accessibility tree', () => {
    const { container } = render(
      <>
        <SessionDot status="error" />
        <UnreadDot />
      </>,
    )
    const err = container.querySelector('[data-status="error"] svg')
    expect(err).not.toBeNull()
    expect(err).toHaveAttribute('aria-hidden', 'true')
    expect(container.querySelector('[data-testid="unread-dot"]')).toHaveAttribute('role', 'img')
  })
})

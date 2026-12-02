import { fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ClampedBlock } from './ClampedBlock'

// jsdom 不做布局：用 offsetHeight 假装内容的自然高度（根字号 16px，折叠阈值 30rem = 480px）
function contentHeight(px: number): void {
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockReturnValue(px)
}

afterEach(() => vi.restoreAllMocks())

describe('ClampedBlock', () => {
  it('shows short content as is, with no toggle', () => {
    contentHeight(470)
    render(<ClampedBlock testId="b">text</ClampedBlock>)
    expect(screen.getByTestId('b')).not.toHaveAttribute('data-folded')
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('folds tall content to 25rem; "Show all" unfolds it and "Show less" folds it again', async () => {
    contentHeight(1200)
    const user = userEvent.setup()
    render(<ClampedBlock testId="b">text</ClampedBlock>)
    const block = screen.getByTestId('b')
    expect(block).toHaveAttribute('data-folded', 'true')
    expect(block.style.maxHeight).toBe('25rem')
    // 折起时内容仍在（读屏能读全文），按钮说明它控制哪一块
    expect(block).toHaveTextContent('text')
    const toggle = screen.getByRole('button', { name: 'Show all' })
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(toggle).toHaveAttribute('aria-controls', block.id)

    await user.click(toggle)
    expect(block).not.toHaveAttribute('data-folded')
    expect(block.style.maxHeight).toBe('')
    expect(screen.getByRole('button', { name: 'Show less' })).toHaveAttribute('aria-expanded', 'true')

    await user.click(screen.getByRole('button', { name: 'Show less' }))
    expect(block).toHaveAttribute('data-folded', 'true')
  })

  it('unfolds when the hidden part gets scrolled to (focus or find in page moved it)', () => {
    contentHeight(1200)
    render(<ClampedBlock testId="b">text</ClampedBlock>)
    fireEvent.scroll(screen.getByTestId('b'))
    expect(screen.getByTestId('b')).not.toHaveAttribute('data-folded')
    expect(screen.getByRole('button', { name: 'Show less' })).toBeInTheDocument()
  })
})

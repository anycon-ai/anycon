import { render, screen, waitFor } from '@testing-library/react'
import { beforeEach, describe, expect, it } from 'vitest'
import { clearHighlightCache, CODE_BLOCK_HIGHLIGHT_MAX_CHARS } from '@/lib/highlight'
import { CodeBlock } from './CodeBlock'

beforeEach(() => clearHighlightCache())

describe('CodeBlock', () => {
  it('names its copy button after what it copies, and its scroller is a focusable, named region', () => {
    render(<CodeBlock code="const a = 1" lang="ts" streaming />)
    expect(screen.getByRole('button', { name: 'Copy code' })).toBeInTheDocument()
    const region = screen.getByRole('region', { name: 'ts code' })
    expect(region).toHaveAttribute('tabindex', '0')
    expect(region).toHaveTextContent('const a = 1')
  })

  it('a block without a language is just “Code”', () => {
    render(<CodeBlock code={'a\nb'} />)
    expect(screen.getByRole('region', { name: 'Code' })).toBeInTheDocument()
  })

  it('stays plain text while streaming, and highlights once done', async () => {
    const { rerender } = render(<CodeBlock code="let x = 1" lang="ts" streaming />)
    expect(screen.getByTestId('code-block')).toHaveAttribute('data-highlighted', 'false')
    rerender(<CodeBlock code="let x = 1" lang="ts" />)
    await waitFor(() => expect(screen.getByTestId('code-block')).toHaveAttribute('data-highlighted', 'true'), { timeout: 10_000 })
    expect(screen.getByTestId('code-block').querySelector('pre.shiki')).not.toBeNull()
  }, 15_000)

  it('mounted again (a row scrolling back into view) it is highlighted from the first render', async () => {
    const first = render(<CodeBlock code="fn main() {}" lang="rust" />)
    await waitFor(() => expect(screen.getByTestId('code-block')).toHaveAttribute('data-highlighted', 'true'), { timeout: 10_000 })
    first.unmount()
    render(<CodeBlock code="fn main() {}" lang="rust" />)
    expect(screen.getByTestId('code-block')).toHaveAttribute('data-highlighted', 'true')
  }, 15_000)

  it('does not highlight a block over the size cap', async () => {
    const code = 'x'.repeat(CODE_BLOCK_HIGHLIGHT_MAX_CHARS + 1)
    render(<CodeBlock code={code} lang="ts" />)
    // 给异步高亮一个机会：真开始了的话这时已经有结果
    await new Promise((r) => setTimeout(r, 50))
    expect(screen.getByTestId('code-block')).toHaveAttribute('data-highlighted', 'false')
  })
})

import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { AgentGlyph } from './AgentGlyph'

const glyph = (agent: string): Element => render(<AgentGlyph agent={agent} />).container.firstElementChild!

describe('AgentGlyph', () => {
  it('draws the logo in the text color, hidden from screen readers', () => {
    const el = glyph('claude-code')
    expect(el.tagName).toBe('svg')
    expect(el).toHaveAttribute('fill', 'currentColor')
    expect(el).toHaveAttribute('aria-hidden')
  })

  it('uses the same logo for a mirrored agent (`<agent>@<node>`)', () => {
    expect(glyph('codex@m1').innerHTML).toBe(glyph('codex').innerHTML)
  })

  it('falls back to letters, then to the generic agent icon, also for ids that are object property names', () => {
    expect(glyph('mock')).toHaveTextContent('M')
    for (const id of ['something-new', 'constructor']) expect(glyph(id)).toHaveClass('lucide-bot')
  })
})

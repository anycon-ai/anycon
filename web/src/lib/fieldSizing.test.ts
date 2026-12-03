import { afterEach, describe, expect, it, vi } from 'vitest'
import { supportsFieldSizing } from './fieldSizing'

afterEach(() => vi.unstubAllGlobals())

describe('supportsFieldSizing', () => {
  it('asks CSS.supports for field-sizing: content', () => {
    const supports = vi.fn(() => true)
    vi.stubGlobal('CSS', { supports })
    expect(supportsFieldSizing()).toBe(true)
    expect(supports).toHaveBeenCalledWith('field-sizing', 'content')
    vi.stubGlobal('CSS', { supports: () => false })
    expect(supportsFieldSizing()).toBe(false)
  })

  it('is false where there is no CSS.supports', () => {
    vi.stubGlobal('CSS', undefined)
    expect(supportsFieldSizing()).toBe(false)
    vi.stubGlobal('CSS', {})
    expect(supportsFieldSizing()).toBe(false)
  })
})

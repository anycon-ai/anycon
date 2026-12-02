import { describe, expect, it } from 'vitest'
import { isImeKey } from './ime'

describe('isImeKey', () => {
  it('is true while composing, and for the keyCode 229 that Safari sends after compositionend', () => {
    expect(isImeKey(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true }))).toBe(true)
    expect(isImeKey(new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229 }))).toBe(true)
    expect(isImeKey(new KeyboardEvent('keydown', { key: 'Escape', keyCode: 229 }))).toBe(true)
  })

  it('is false for a plain key press', () => {
    expect(isImeKey(new KeyboardEvent('keydown', { key: 'Enter', keyCode: 13 }))).toBe(false)
    expect(isImeKey(new KeyboardEvent('keydown', { key: 'Escape' }))).toBe(false)
  })

  it('reads a React event through its nativeEvent', () => {
    expect(isImeKey({ nativeEvent: new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229 }) })).toBe(true)
    expect(isImeKey({ nativeEvent: new KeyboardEvent('keydown', { key: 'Enter', isComposing: true }) })).toBe(true)
    expect(isImeKey({ nativeEvent: new KeyboardEvent('keydown', { key: 'Enter', keyCode: 13 }) })).toBe(false)
  })
})

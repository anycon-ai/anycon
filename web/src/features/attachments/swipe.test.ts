import { describe, expect, it } from 'vitest'
import { DISMISS_DISTANCE, dismissOffset, dismissOverlayOpacity, dismissVerdict } from './swipe'

describe('dismissVerdict', () => {
  it('closes on a long enough downward touch swipe, however slow', () => {
    expect(dismissVerdict(0, DISMISS_DISTANCE, 2000, 'touch')).toBe(true)
    expect(dismissVerdict(30, 140, 2000, 'touch')).toBe(true)
    expect(dismissVerdict(0, DISMISS_DISTANCE - 1, 2000, 'touch')).toBe(false)
  })

  it('closes on a quick short flick, but not on a twitch', () => {
    expect(dismissVerdict(0, 40, 50, 'touch')).toBe(true)
    expect(dismissVerdict(0, 40, 400, 'touch')).toBe(false)
    expect(dismissVerdict(0, 10, 5, 'touch')).toBe(false)
  })

  it('ignores mouse and pen, upward and sideways swipes', () => {
    expect(dismissVerdict(0, 200, 100, 'mouse')).toBe(false)
    expect(dismissVerdict(0, 200, 100, 'pen')).toBe(false)
    expect(dismissVerdict(0, -200, 100, 'touch')).toBe(false)
    expect(dismissVerdict(200, 150, 100, 'touch')).toBe(false)
  })
})

describe('dismissOffset / dismissOverlayOpacity', () => {
  it('follows the finger downward only', () => {
    expect(dismissOffset(0, 50)).toBe(50)
    expect(dismissOffset(0, -50)).toBe(0)
    expect(dismissOffset(100, 50)).toBe(0)
  })

  it('fades the overlay as the dialog moves down, never below 0.4', () => {
    expect(dismissOverlayOpacity(0)).toBe(1)
    expect(dismissOverlayOpacity(DISMISS_DISTANCE)).toBeCloseTo(0.75)
    expect(dismissOverlayOpacity(10_000)).toBeCloseTo(0.4)
  })
})

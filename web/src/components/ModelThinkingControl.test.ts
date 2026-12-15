import { describe, expect, it } from 'vitest'
import { labelLayout } from './ModelThinkingControl'

describe('labelLayout', () => {
  it('shows every label when they fit', () => {
    const out = labelLayout([20, 30, 20], 200, 16, 1)
    expect(out.every((l) => l.visible)).toBe(true)
    expect(out[0]!.left).toBe(0)
    expect(out[1]!.left).toBe(100 - 15)
    expect(out[2]!.left).toBe(180)
  })

  it('keeps only the selected label and non-colliding ends when crowded', () => {
    // 七档挤在 264px 里（截图里的 Codex 等级）
    const widths = [22, 40, 26, 50, 24, 28, 54]
    const out = labelLayout(widths, 264, 16, 2)
    expect(out.map((l) => l.visible)).toEqual([true, false, true, false, false, false, true])
  })

  it('hides an end label that would overlap the selected one', () => {
    const widths = [22, 40, 26, 50, 24, 28, 54]
    const out = labelLayout(widths, 264, 16, 5)
    expect(out.map((l) => l.visible)).toEqual([true, false, false, false, false, true, false])
  })

  it('clamps the selected label inside the row', () => {
    const out = labelLayout([60, 60, 60, 60, 60], 150, 16, 1)
    expect(out[1]!.visible).toBe(true)
    expect(out[1]!.left).toBeGreaterThanOrEqual(0)
    expect(out[1]!.left + 60).toBeLessThanOrEqual(150)
  })
})

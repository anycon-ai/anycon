import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { PALETTE_IDS } from './palettes'

const root = document.documentElement
const style = document.createElement('style')
style.textContent = readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), './palettes.css'), 'utf8')

beforeEach(() => document.head.append(style))
afterEach(() => {
  style.remove()
  root.classList.remove('dark')
  delete root.dataset.palette
})

function luminance(color: string): number {
  expect(color).toMatch(/^#[\da-f]{6}$/)
  const channels = [1, 3, 5].map((offset) => {
    const value = parseInt(color.slice(offset, offset + 2), 16) / 255
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4
  })
  const [red, green, blue] = channels as [number, number, number]
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue
}

it.each(PALETTE_IDS.flatMap((palette) => ['light', 'dark'].map((mode) => ({ palette, mode }))))(
  '$palette / $mode meets the design contrast requirements',
  ({ palette, mode }) => {
    root.dataset.palette = palette
    root.classList.toggle('dark', mode === 'dark')
    const css = getComputedStyle(root)
    const contrast = (foreground: string, background: string, minimum: number) => {
      const a = luminance(css.getPropertyValue(`--${foreground}`).trim())
      const b = luminance(css.getPropertyValue(`--${background}`).trim())
      expect((Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05), `${foreground} on ${background}`).toBeGreaterThanOrEqual(minimum)
    }

    for (const bg of ['bg', 'bg-subtle', 'bg-muted', 'bg-hover', 'surface', 'accent-subtle']) {
      for (const fg of ['fg-strong', 'fg', 'fg-muted', 'accent-text']) contrast(fg, bg, 4.5)
      contrast('accent', bg, 3)
      contrast('fg-subtle', bg, 3)
    }
    contrast('accent-fg', 'accent', 4.5)
    contrast('accent-fg', 'accent-hover', 4.5)
    for (const status of ['success', 'warning', 'danger', 'info']) {
      contrast(status, 'bg', 4.5)
      contrast(status, `${status}-subtle`, 4.5)
    }
    for (const status of ['success', 'warning', 'danger']) contrast(`${status}-fg`, status, 4.5)
  },
)

it('scopes each thumbnail to its own palette in either document mode', () => {
  const preview = document.createElement('span')
  document.body.append(preview)
  try {
    for (const dark of [false, true]) {
      root.classList.toggle('dark', dark)
      const displayed = new Set<string>()
      for (const palette of PALETTE_IDS) {
        root.dataset.palette = palette
        const pageColor = getComputedStyle(root).getPropertyValue('--bg').trim()
        root.dataset.palette = palette === 'default' ? 'paper' : 'default'
        preview.dataset.palette = palette
        const previewColor = getComputedStyle(preview).getPropertyValue('--bg').trim()
        expect(previewColor).toBe(pageColor)
        displayed.add(previewColor)
      }
      expect(displayed.size).toBe(PALETTE_IDS.length)
    }
  } finally {
    preview.remove()
  }
})

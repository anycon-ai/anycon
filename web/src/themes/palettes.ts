export const PALETTES = {
  default: 'appearance.paletteClassic',
  paper: 'appearance.palettePaper',
  iris: 'appearance.paletteIris',
} as const

export type Palette = keyof typeof PALETTES

export const PALETTE_IDS = Object.keys(PALETTES) as Palette[]

export function isPalette(value: unknown): value is Palette {
  return typeof value === 'string' && Object.hasOwn(PALETTES, value)
}

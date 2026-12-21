import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import type { Plugin } from 'vite'
import { PALETTE_IDS } from '../src/themes/palettes'

const paletteFile = resolve(dirname(fileURLToPath(import.meta.url)), '../src/themes/palettes.css')

export function renderThemeHtml(html: string): string {
  const css = readFileSync(paletteFile, 'utf8')
  return html.replace('<!-- theme-colors -->', `<style id="palette-tokens">\n${css}</style>`).replace('__THEME_PALETTES__', PALETTE_IDS.join(' '))
}

export function themeHtml(): Plugin {
  return {
    name: 'anycon-theme-html',
    transformIndexHtml: renderThemeHtml,
    handleHotUpdate({ file, server }) {
      if (file !== paletteFile) return
      server.ws.send({ type: 'full-reload' })
      return []
    },
  }
}

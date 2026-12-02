// 界面语言生效时，也记给 service worker（它读不到 localStorage），推送通知才用同一种语言（ADR-37）。
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { render, waitFor } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { usePrefs } from '@/stores/prefs'
import { readSwLanguage } from '@/sw/directory'
import { THEME_COLOR, ThemeEffects } from './ThemeEffects'

// 测试配置关掉了 CSS（`css: false`，连 `?raw` 也是空串），直接读文件
const read = (path: string): string => readFileSync(resolve(dirname(fileURLToPath(import.meta.url)), path), 'utf8')

afterEach(async () => {
  usePrefs.setState({ language: 'auto' })
  await i18n.changeLanguage('en')
  indexedDB.deleteDatabase('anycon-sw')
})

describe('ThemeEffects — language for the service worker', () => {
  it('stores a language the user picked, and follows it when it changes', async () => {
    usePrefs.setState({ language: 'zh' })
    render(<ThemeEffects />)
    await waitFor(async () => expect(await readSwLanguage()).toBe('zh'))
    usePrefs.setState({ language: 'en' })
    await waitFor(async () => expect(await readSwLanguage()).toBe('en'))
  })

  it('"auto" stores nothing and leaves no database behind: the service worker follows the browser language by the same rule', async () => {
    Object.defineProperty(navigator, 'language', { configurable: true, value: 'zh-CN' })
    try {
      usePrefs.setState({ language: 'auto' })
      render(<ThemeEffects />)
      await waitFor(() => expect(document.documentElement.lang).toBe('zh'))
      await new Promise((r) => setTimeout(r, 30))
      expect((await indexedDB.databases()).map((d) => d.name)).not.toContain('anycon-sw')
      expect(await readSwLanguage()).toBeUndefined()
    } finally {
      Reflect.deleteProperty(navigator, 'language')
    }
  })

  it('going back from a picked language to "auto" removes the stored one', async () => {
    usePrefs.setState({ language: 'zh' })
    render(<ThemeEffects />)
    await waitFor(async () => expect(await readSwLanguage()).toBe('zh'))
    usePrefs.setState({ language: 'auto' })
    await waitFor(async () => expect((await indexedDB.databases()).map((d) => d.name)).not.toContain('anycon-sw'))
  })
})

describe('ThemeEffects — browser UI follows the theme in use', () => {
  const metas: HTMLMetaElement[] = []
  const addMeta = (name: string, content: string, media?: string): void => {
    const m = document.createElement('meta')
    m.name = name
    m.content = content
    if (media) m.media = media
    document.head.append(m)
    metas.push(m)
  }

  afterEach(() => {
    metas.splice(0).forEach((m) => m.remove())
    usePrefs.setState({ theme: 'system' })
    document.documentElement.classList.remove('dark')
  })

  it('a picked theme rewrites both media-specific theme-color tags and the color-scheme meta', async () => {
    // index.html 的写法：按系统深浅两条 theme-color + 一条 color-scheme
    addMeta('theme-color', THEME_COLOR.dark, '(prefers-color-scheme: dark)')
    addMeta('theme-color', THEME_COLOR.light, '(prefers-color-scheme: light)')
    addMeta('color-scheme', 'light dark')
    usePrefs.setState({ theme: 'dark' })
    render(<ThemeEffects />)
    await waitFor(() => expect(document.documentElement).toHaveClass('dark'))
    expect(metas.slice(0, 2).map((m) => m.content)).toEqual([THEME_COLOR.dark, THEME_COLOR.dark])
    expect(metas[2]!.content).toBe('dark')
    usePrefs.setState({ theme: 'light' })
    await waitFor(() => expect(document.documentElement).not.toHaveClass('dark'))
    expect(metas.slice(0, 2).map((m) => m.content)).toEqual([THEME_COLOR.light, THEME_COLOR.light])
    expect(metas[2]!.content).toBe('light')
  })

  it('the colors match --bg of both themes in index.css and the first-paint script public/theme.js', () => {
    const css = read('../index.css')
    const themeJs = read('../../public/theme.js')
    const indexHtml = read('../../index.html')
    const bg = (block: string): string | undefined => new RegExp(`${block}\\s*\\{[^}]*?--bg:\\s*(#[0-9a-f]{6})`, 'i').exec(css)?.[1]
    expect(bg(':root')).toBe(THEME_COLOR.light)
    expect(bg('\\.dark')).toBe(THEME_COLOR.dark)
    expect(themeJs).toContain(`'${THEME_COLOR.dark}'`)
    expect(themeJs).toContain(`'${THEME_COLOR.light}'`)
    expect(indexHtml).toContain('<meta name="color-scheme" content="light dark" />')
  })
})

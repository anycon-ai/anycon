// 界面语言生效时，也记给 service worker（它读不到 localStorage），推送通知才用同一种语言（ADR-37）。
import { readFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { runInNewContext } from 'node:vm'
import { act, render, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import { usePrefs } from '@/stores/prefs'
import { readSwLanguage } from '@/sw/directory'
import { PALETTE_IDS } from '@/themes/palettes'
import { renderThemeHtml } from '../../scripts/theme-html'
import { ThemeEffects } from './ThemeEffects'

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

describe('browser theme before and after React starts', () => {
  const index = renderThemeHtml(read('../../index.html'))
  const script = read('../../public/theme.js')
  const root = document.documentElement
  const inserted: Element[] = []
  let firstPaintScript: HTMLScriptElement
  let dark = false
  const changes = new EventTarget()

  const color = () => getComputedStyle(root).getPropertyValue('--bg').trim()
  const metas = () => [...document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')].map((m) => m.content)
  const scheme = () => document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')?.content

  function boot(readStorage: () => string | null) {
    // VM 执行真正的外置脚本，同时使用当前文档里的主题 CSS 和 meta。
    runInNewContext(script, {
      document: {
        currentScript: firstPaintScript,
        documentElement: root,
        querySelector: document.querySelector.bind(document),
        querySelectorAll: document.querySelectorAll.bind(document),
      },
      localStorage: { getItem: readStorage },
      getComputedStyle: window.getComputedStyle.bind(window),
      matchMedia: window.matchMedia,
    })
  }

  function expectTheme(palette: string, isDark: boolean) {
    expect(root.dataset.palette).toBe(palette)
    expect(root.classList.contains('dark')).toBe(isDark)
    expect(color()).toMatch(/^#[\da-f]{6}$/)
    expect(metas()).toEqual([color(), color()])
    expect(scheme()).toBe(isDark ? 'dark' : 'light')
    expect(getComputedStyle(root).colorScheme).toBe(scheme())
  }

  beforeEach(() => {
    const firstPaint = new DOMParser().parseFromString(index, 'text/html')
    firstPaintScript = firstPaint.querySelector<HTMLScriptElement>('script[src="/theme.js"]')!
    for (const node of firstPaint.querySelectorAll('style, meta[name="theme-color"], meta[name="color-scheme"]')) {
      inserted.push(document.head.appendChild(node.cloneNode(true)) as Element)
    }
    vi.spyOn(window, 'matchMedia').mockImplementation((media) => ({
      media,
      get matches() { return dark },
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: changes.addEventListener.bind(changes),
      removeEventListener: changes.removeEventListener.bind(changes),
      dispatchEvent: changes.dispatchEvent.bind(changes),
    }))
  })

  afterEach(() => {
    inserted.splice(0).forEach((node) => node.remove())
    usePrefs.setState({ theme: 'system', palette: 'default', fontSize: 'md', compact: false })
    root.classList.remove('dark')
    delete root.dataset.palette
    delete root.dataset.font
    delete root.dataset.compact
    dark = false
  })

  it('inlines the palette CSS before the external script with working default metas', () => {
    expect(index.indexOf('id="palette-tokens"')).toBeGreaterThan(0)
    expect(index.indexOf('id="palette-tokens"')).toBeLessThan(index.indexOf('src="/theme.js"'))
    expect([...firstPaintScript.attributes].find((attr) => attr.name === 'data-palettes')?.value.split(' ')).toEqual(PALETTE_IDS)
    const [darkBackground, lightBackground] = metas()
    expect(lightBackground).toBe(color())
    root.classList.add('dark')
    expect(darkBackground).toBe(color())
    expect(scheme()).toBe('light dark')
    const bootStyle = document.getElementById('boot-splash-style')?.textContent
    expect(bootStyle).toContain('background: var(--bg);')
    expect(bootStyle).toContain('background: var(--bg-muted);')
  })

  it.each(PALETTE_IDS.flatMap((palette) => (['light', 'dark'] as const).map((theme) => ({ palette, theme }))))(
    'keeps $palette / $theme through startup',
    ({ palette, theme }) => {
      dark = theme === 'light'
      const stored = { palette, theme, fontSize: 'lg' as const, compact: true }
      boot(() => JSON.stringify({ version: 1, state: stored }))
      expectTheme(palette, !dark)
      const firstColor = color()
      expect(root.dataset.font).toBe('lg')
      expect(root.dataset.compact).toBe('1')
      usePrefs.setState(stored)
      render(<ThemeEffects />)
      expectTheme(palette, !dark)
      expect(color()).toBe(firstColor)
    },
  )

  it.each([
    () => null,
    () => 'null',
    () => '{',
    () => { throw new Error('storage disabled') },
    () => JSON.stringify({ version: 1, state: { theme: 'bad', palette: 'unknown', fontSize: 'bad', compact: 'false' } }),
    () => JSON.stringify({ version: 2, state: { theme: 'light', palette: 'paper' } }),
  ])('applies the system mode with unavailable or invalid preferences', (readStorage) => {
    dark = true
    boot(readStorage)
    expectTheme('default', true)
    expect(root.dataset.font).toBe('md')
    expect(root.dataset.compact).toBeUndefined()
  })

  it('updates the palette independently and follows system changes only in system mode', () => {
    usePrefs.setState({ palette: 'paper', theme: 'system' })
    render(<ThemeEffects />)
    expectTheme('paper', false)
    const system = (isDark: boolean) => act(() => {
      dark = isDark
      changes.dispatchEvent(new Event('change'))
    })
    system(true)
    expectTheme('paper', true)
    act(() => usePrefs.setState({ palette: 'iris' }))
    expectTheme('iris', true)
    act(() => usePrefs.setState({ theme: 'light' }))
    expectTheme('iris', false)
    system(false)
    system(true)
    expectTheme('iris', false)
    act(() => usePrefs.setState({ theme: 'system' }))
    expectTheme('iris', true)
  })
})

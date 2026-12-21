// 启动画面：index.html 的静态那块和 React 渲染的这块要长得一样、动画相位接得上（spec/web.md § 8）。
import { render } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import indexHtml from '../../index.html?raw'
import { BOOT_ANIMATION_MS, BOOT_FADE_IN_AFTER_MS, BootSplash, bootAnimationVars, removeStaticBootSplash, STATIC_BOOT_SPLASH_ID } from './BootSplash'
import { MARK_D } from './Logo'

const staticDoc = new DOMParser().parseFromString(indexHtml, 'text/html')

describe('the static splash in index.html', () => {
  it('sits outside #root, so React’s first render does not wipe it', () => {
    const splash = staticDoc.getElementById(STATIC_BOOT_SPLASH_ID)
    expect(splash).not.toBeNull()
    expect(staticDoc.getElementById('root')?.contains(splash)).toBe(false)
    expect(staticDoc.getElementById('root')?.children).toHaveLength(0)
  })

  it('has the same structure and classes as <BootSplash>, with the same mark', () => {
    const splash = staticDoc.getElementById(STATIC_BOOT_SPLASH_ID)!
    const { container } = render(<BootSplash />)
    const live = container.querySelector('.boot-splash')!
    for (const sel of ['svg.boot-mark', '.boot-bar']) {
      expect(splash.querySelector(sel), sel).not.toBeNull()
      expect(live.querySelector(sel), sel).not.toBeNull()
    }
    expect(splash.querySelector('clipPath path')?.getAttribute('d')).toBe(MARK_D)
  })

  it('uses the same animation period and fade-in delay as the component', () => {
    const css = staticDoc.getElementById('boot-splash-style')?.textContent ?? ''
    expect(css.match(/\b(\d+)ms\b[^;]*infinite/g)?.every((m) => m.startsWith(`${BOOT_ANIMATION_MS}ms`))).toBe(true)
    expect(css).toContain(`var(--boot-in-delay, ${BOOT_FADE_IN_AFTER_MS}ms)`)
  })
})

describe('bootAnimationVars', () => {
  it('continues the page-time phase and fades in relative to page open', () => {
    expect(bootAnimationVars(100)).toEqual({ '--boot-delay': '-100ms', '--boot-in-delay': `${BOOT_FADE_IN_AFTER_MS - 100}ms` })
    expect(bootAnimationVars(BOOT_ANIMATION_MS * 3 + 250)).toEqual({ '--boot-delay': '-250ms', '--boot-in-delay': `${BOOT_FADE_IN_AFTER_MS - BOOT_ANIMATION_MS * 3 - 250}ms` })
  })
})

describe('<BootSplash>', () => {
  it('announces that the app is starting', () => {
    const { getByRole } = render(<BootSplash />)
    expect(getByRole('status').textContent).toBe('Starting Anycon…')
  })
})

describe('removeStaticBootSplash', () => {
  afterEach(() => document.getElementById(STATIC_BOOT_SPLASH_ID)?.remove())

  it('removes the static splash and is harmless when it is already gone', () => {
    const el = document.createElement('div')
    el.id = STATIC_BOOT_SPLASH_ID
    document.body.append(el)
    removeStaticBootSplash()
    expect(document.getElementById(STATIC_BOOT_SPLASH_ID)).toBeNull()
    expect(() => removeStaticBootSplash()).not.toThrow()
  })
})

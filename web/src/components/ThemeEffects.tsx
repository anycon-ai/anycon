import { useEffect } from 'react'
import { applyLanguagePref } from '@/i18n'
import { applyZoomLock } from '@/lib/zoom'
import { syncSwLanguage } from '@/sw/directory'
import { usePrefs } from '@/stores/prefs'

/**
 * 浏览器自己画的部分（地址栏 / 状态栏的 theme-color、首帧画布和原生控件的 color-scheme）跟着实际用的主题走。
 * index.html 里 theme-color 按系统深浅给了两条带 media 的；用户选的主题和系统不同时，两条都改成当前主题的 `--bg`。
 * 这两个值和 index.css 里两套主题的 `--bg`、public/theme.js（首帧前做同样的事）一致，测试核对三处。
 */
export const THEME_COLOR = { light: '#ffffff', dark: '#121314' } as const

function applyBrowserTheme(dark: boolean): void {
  for (const meta of document.querySelectorAll<HTMLMetaElement>('meta[name="theme-color"]')) meta.content = dark ? THEME_COLOR.dark : THEME_COLOR.light
  const scheme = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
  if (scheme) scheme.content = dark ? 'dark' : 'light'
}

/** 把外观偏好落到 <html>：主题 class（连同浏览器界面的主题色）、字号档、紧凑模式、禁止缩放、语言。 */
export function ThemeEffects() {
  const theme = usePrefs((s) => s.theme)
  const fontSize = usePrefs((s) => s.fontSize)
  const compact = usePrefs((s) => s.compact)
  const blockZoom = usePrefs((s) => s.blockZoom)
  const language = usePrefs((s) => s.language)

  useEffect(() => {
    const root = document.documentElement
    const mq = window.matchMedia('(prefers-color-scheme: dark)')
    const apply = (): void => {
      const dark = theme === 'dark' || (theme === 'system' && mq.matches)
      root.classList.toggle('dark', dark)
      applyBrowserTheme(dark)
    }
    apply()
    if (theme !== 'system') return
    mq.addEventListener('change', apply)
    return () => mq.removeEventListener('change', apply)
  }, [theme])

  useEffect(() => {
    document.documentElement.dataset.font = fontSize
  }, [fontSize])

  useEffect(() => {
    if (compact) document.documentElement.dataset.compact = '1'
    else delete document.documentElement.dataset.compact
  }, [compact])

  useEffect(() => applyZoomLock(blockZoom), [blockZoom])

  useEffect(() => {
    applyLanguagePref(language)
    // service worker 读不到 localStorage：手动选的语言记到它能读的地方，推送通知才用同一种语言（「自动」时它自己跟浏览器语言）
    void syncSwLanguage(language)
  }, [language])

  return null
}

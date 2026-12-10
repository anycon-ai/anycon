import { useSyncExternalStore } from 'react'

/** 订阅 CSS 媒体查询。服务端 / 不支持 matchMedia 的环境返回 fallback。 */
export function useMediaQuery(query: string, fallback = false): boolean {
  return useSyncExternalStore(
    (cb) => {
      if (typeof window === 'undefined' || !window.matchMedia) return () => {}
      const mq = window.matchMedia(query)
      mq.addEventListener('change', cb)
      return () => mq.removeEventListener('change', cb)
    },
    () => (typeof window !== 'undefined' && window.matchMedia ? window.matchMedia(query).matches : fallback),
    () => fallback,
  )
}

/**
 * ≥ 48rem（默认字号下 768px，Tailwind 的 `md`）：桌面 / 平板，选项栏内联；否则选项收进「⚙」底部弹层。
 * JS 里的断点都写 rem、和 Tailwind 的断点同一个单位：浏览器默认字号不是 16px 时，两边才在同一个宽度切换。
 */
export function useIsWide(): boolean {
  return useMediaQuery('(min-width: 48rem)', true)
}

/**
 * 手机没有悬停，并且宽度小于 48rem 或高度小于 30rem。
 * 宽度条件覆盖竖屏手机和窄屏触屏。高度条件覆盖横过来后宽度达到 48rem 的手机。
 * `useIsWide()` 只按宽度切换布局。这里也考虑悬停能力，所以窄的桌面窗口仍会保留会话按钮。
 */
export function useIsPhone(): boolean {
  const wide = useIsWide()
  const tall = useMediaQuery('(min-height: 30rem)', true)
  const noHover = useMediaQuery('(hover: none)', false)
  return noHover && (!wide || !tall)
}

/** 粗指针（手机 / 平板触屏）：Enter 默认换行。 */
export function useIsTouch(): boolean {
  return useMediaQuery('(pointer: coarse)', false)
}

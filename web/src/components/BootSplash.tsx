import { useState, type CSSProperties } from 'react'
import { useTranslation } from 'react-i18next'
import { Logo } from './Logo'

/** 启动画面动画一轮的时长，和 index.html 里 `.boot-mark` / `.boot-bar::after` 的一致。 */
export const BOOT_ANIMATION_MS = 1600
/** 页面打开后这么久才淡入：缓存命中、很快就能画出界面时不闪一下启动画面。和 index.html 的 `--boot-in-delay` 默认值一致。 */
export const BOOT_FADE_IN_AFTER_MS = 150

/** index.html 里那块静态启动画面的 id（在 #root 外面）。 */
export const STATIC_BOOT_SPLASH_ID = 'boot-splash'

/** 撤掉 index.html 里的静态启动画面。重复调用无害。 */
export function removeStaticBootSplash(): void {
  document.getElementById(STATIC_BOOT_SPLASH_ID)?.remove()
}

/**
 * 动画对齐到页面时间（`performance.now()` 从导航开始算）。index.html 里的那一块从页面打开就开始动，
 * 这里换上来的同样结构用负的 `animation-delay` 接着同一个相位，淡入也按页面打开的时刻算，换元素时画面不跳。
 */
export function bootAnimationVars(now: number): CSSProperties {
  return {
    '--boot-delay': `${-(now % BOOT_ANIMATION_MS)}ms`,
    '--boot-in-delay': `${BOOT_FADE_IN_AFTER_MS - now}ms`,
  } as CSSProperties
}

/**
 * 启动画面（spec/web.md § 8）：主标呼吸 + 一条来回的细进度条，铺满整个视口。
 * 结构和 class 与 index.html 里 JS 加载前的那一块相同，样式也在那里（内联，主 CSS 没到也能画）。
 * index.html 那块盖到路由第一次提交；AppGate 启动传输层时接着用这个，从打开页面到出现界面看起来是同一个画面。
 */
export function BootSplash() {
  const { t } = useTranslation()
  const [style] = useState(() => bootAnimationVars(performance.now()))
  return (
    <div className="boot-splash" role="status" style={style} data-testid="boot-splash">
      <Logo withWord={false} markClassName="boot-mark" />
      <span className="boot-bar" aria-hidden />
      <span className="sr-only">{t('app.starting')}</span>
    </div>
  )
}

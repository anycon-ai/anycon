// 测试里切换视口断点：`useMediaQuery` 读 `window.matchMedia`，这里按 `(min-width: N)` 和给定宽度算（`px`，或按 16px 换算的 `rem`）。
// 不调用的话 setup.ts 里的默认值让所有 min-width 查询都成立（桌面）。
export type Viewport = 'phone' | 'tablet' | 'desktop'

const WIDTH: Record<Viewport, number> = { phone: 390, tablet: 900, desktop: 1440 }

/** 查询里 `min-width` 的像素值（`rem` 按 16px 算）；没有时返回 null。 */
export function minWidthPx(query: string): number | null {
  const m = /min-width:\s*([\d.]+)(px|rem|em)/.exec(query)
  if (!m) return null
  return m[2] === 'px' ? Number(m[1]) : Number(m[1]) * 16
}

export function setViewport(v: Viewport): void {
  const width = WIDTH[v]
  window.matchMedia = ((query: string) => {
    const min = minWidthPx(query)
    return {
      matches: min !== null ? width >= min : false,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }
  }) as unknown as typeof window.matchMedia
}

export function resetViewport(): void {
  setViewport('desktop')
}

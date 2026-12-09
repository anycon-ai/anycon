// 测试里按给定的宽高计算 `matchMedia`（`px`，或按 16px 换算的 `rem` / `em`）。
// 默认支持悬停，传 `hover: false` 时匹配 `(hover: none)`。
// 不调用的话 setup.ts 里的默认值让所有 min-width 查询都成立（桌面）。
export type Viewport = 'phone' | 'phone-landscape' | 'tablet' | 'desktop'

const WIDTH: Record<Viewport, number> = { phone: 390, 'phone-landscape': 932, tablet: 900, desktop: 1440 }

/** 查询里 `min-width` 的像素值（`rem` 按 16px 算）；没有时返回 null。 */
export function minWidthPx(query: string): number | null {
  return queryLengthPx(query, 'min-width')
}

function queryLengthPx(query: string, feature: 'min-width' | 'min-height' | 'max-height'): number | null {
  const m = new RegExp(`${feature}:\\s*([\\d.]+)(px|rem|em)`).exec(query)
  if (!m) return null
  return m[2] === 'px' ? Number(m[1]) : Number(m[1]) * 16
}

export function setViewport(v: Viewport, { hover = true }: { hover?: boolean } = {}): void {
  const width = WIDTH[v]
  const height = v === 'phone-landscape' ? 430 : 900
  window.matchMedia = (query: string) => {
    const minWidth = minWidthPx(query)
    const minHeight = queryLengthPx(query, 'min-height')
    const maxHeight = queryLengthPx(query, 'max-height')
    const hasSizeConstraint = minWidth !== null || minHeight !== null || maxHeight !== null
    const matchesSize = hasSizeConstraint
      && (minWidth === null || width >= minWidth)
      && (minHeight === null || height >= minHeight)
      && (maxHeight === null || height <= maxHeight)
    return {
      matches: query === '(hover: none)' ? !hover : matchesSize,
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => false,
    }
  }
}

export function resetViewport(): void {
  setViewport('desktop')
}

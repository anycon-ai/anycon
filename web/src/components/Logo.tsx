import { useId } from 'react'
import { cn } from '@/ui/cn'

/** 主标外形：A 的轮廓 + 中间的 C（evenodd 挖空）。和 `public/logo.svg`、`public/favicon.svg` 是同一条路径。 */
const BODY =
  'M119 38 C125 25 137 25 143 39 L211 190 C218 205 227 216 238 222 C219 231 198 226 187 211 L164 175 H94 L74 218 C69 228 59 232 48 230 L23 225 C37 218 47 208 53 194 Z'
const HOLE =
  'M156.870058 99.129942 A38 38 0 1 0 156.870058 152.870058 A8 8 0 0 0 145.556349 141.556349 A22 22 0 1 1 145.556349 110.443651 A8 8 0 0 0 156.870058 99.129942 Z'
export const MARK_D = `${BODY} ${HOLE}`
/** 「新消息」按钮用的变体：同一个 A，中间挖的是圆头的「＋」而不是 C。和 `public/logo-plus.svg` 是同一条路径。 */
const PLUS =
  'M140 98 A10 10 0 0 0 120 98 V116 H102 A10 10 0 0 0 102 136 H120 V154 A10 10 0 0 0 140 154 V136 H158 A10 10 0 0 0 158 116 H140 Z'
export const PLUS_MARK_D = `${BODY} ${PLUS}`

/** 跟随文字颜色的小图标，沿用 favicon 的裁切，让 14px 下的 C 也看得清。 */
export function AnyconMark({ className }: { className?: string }) {
  return (
    <svg viewBox="12 12 232 232" className={cn('shrink-0', className)} aria-hidden>
      <path fill="currentColor" fillRule="evenodd" d={MARK_D} />
    </svg>
  )
}

/**
 * 单色的 A+ 图形，颜色跟 `currentColor`，放在强调色圆底上当「写消息」按钮的图标。
 * viewBox 取设计稿 `public/logo-plus.svg` 的裁切（240 见方、左上偏移 10/12），让 A 在圆里视觉居中。
 */
export function PlusMark({ className }: { className?: string }) {
  return (
    <svg viewBox="10 12 240 240" className={cn('shrink-0', className)} aria-hidden>
      <path fill="currentColor" fillRule="evenodd" d={PLUS_MARK_D} />
    </svg>
  )
}

/**
 * 品牌标：彩色主标 + 字标 Anycon。
 * 图形内联自 `public/logo.svg`（设计稿原件，见 DESIGN.md「品牌与图标」），`Logo.test.tsx` 保证外形路径和它一致。
 * 渐变 id 用 `useId` 加前缀，页面上同时有几个 Logo 也不会互相引用错。
 */
export function Logo({ className, markClassName = 'size-7', withWord = true }: { className?: string; /** 图形的尺寸（和需要时的动效 class）。 */ markClassName?: string; withWord?: boolean }) {
  const id = useId().replace(/[^a-zA-Z0-9_-]/g, '')
  const ref = (name: string) => `url(#${id}-${name})`
  return (
    <span className={cn('inline-flex items-center gap-2 font-semibold tracking-tight', className)}>
      <svg viewBox="0 0 256 256" className={cn('shrink-0', markClassName)} aria-hidden>
        <defs>
          <linearGradient id={`${id}-base`} x1="35" y1="225" x2="170" y2="53" gradientUnits="userSpaceOnUse">
            <stop stopColor="#294CEB" />
            <stop offset=".48" stopColor="#426BFF" />
            <stop offset="1" stopColor="#6258F5" />
          </linearGradient>
          <linearGradient id={`${id}-fold`} x1="135" y1="55" x2="232" y2="226" gradientUnits="userSpaceOnUse">
            <stop stopColor="#9C8AFF" />
            <stop offset=".4" stopColor="#6655EF" />
            <stop offset=".72" stopColor="#4935CC" />
            <stop offset="1" stopColor="#B19AFF" />
          </linearGradient>
          <linearGradient id={`${id}-light`} x1="46" y1="214" x2="130" y2="43" gradientUnits="userSpaceOnUse">
            <stop stopColor="#43C7FA" />
            <stop offset=".65" stopColor="#557FFF" />
            <stop offset="1" stopColor="#BBB8FF" />
          </linearGradient>
          <clipPath id={`${id}-clip`}>
            <path fillRule="evenodd" clipRule="evenodd" d={MARK_D} />
          </clipPath>
        </defs>
        <g clipPath={ref('clip')}>
          <path d={BODY} fill={ref('base')} />
          <path
            d="M131 28 C127 51 139 79 151 106 L185 182 C198 212 216 224 238 222 L251 245 H202 L174 208 L138 131 L112 62 Z"
            fill={ref('fold')}
          />
          <path
            d="M119 38 C123 29 127 27 132 28 C120 43 113 63 105 84 L58 204 C54 216 41 224 23 225 C37 218 47 208 53 194 Z"
            fill={ref('light')}
          />
        </g>
      </svg>
      {withWord ? <span>Anycon</span> : null}
    </span>
  )
}

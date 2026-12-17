// class 拼接 + 冲突合并。
//
// 组件把基础类和调用方传进来的 `className` 拼在一起时，同一类属性（圆角、高、内边距、字号、颜色…）
// 只留后写的那个：`cn('rounded-md h-9', 'rounded-full')` → `h-9 rounded-full`。只是把两个 class 都挂上的话，
// 谁生效取决于它们在构建出的 CSS 里的先后，和调用方写在哪里无关（DESIGN.md「组件约定」）。
//
// 合并由 tailwind-merge 做，这里按 `src/index.css` 补上项目自己的部分：
// - `shadow-pop` 是阴影（不然会被当成阴影颜色，和 `shadow-sm` 不冲突）；`animate-pulse-soft` 是动画；
// - 安全区的 `pt-safe` / `pb-safe-4` 这一族归进对应一边的内边距：调用方写 `pb-safe-4` 时盖掉基础类的 `pb-2`；
// - 随指针类型变的尺寸 `control` / `control-sm` / `header` / `icon` 是间距值：`h-control` 和 `h-11`、`size-icon` 和 `size-3` 互相覆盖；`text-control-sm` 是字号；
// - 内容宽度的三档 `max-w-page-narrow` / `-medium` / `-wide` 是容器宽度：和 `max-w-3xl` 互相覆盖；
// - 字号不吃掉前面的 `leading-*`：Tailwind 4 里不带 `/行高` 的字号不直接写 `line-height`，前面的 `leading-*` 照样生效。
//
// 颜色 token（`text-fg-muted`、`bg-bg-subtle`）按颜色处理，字号（`text-sm`、`text-[0.8125rem]`）按字号处理，两组互不影响；
// 不认识的 class（`scroll-thin`、`moment-*`、`chat-column`…）原样保留，不参与合并。
import { extendTailwindMerge } from 'tailwind-merge'

export type ClassValue = string | false | null | undefined | ClassValue[]

/** `safe` 或 `safe-<数字>`：`index.css` 里的 `pt-safe` / `pt-safe-*` 这一族。 */
const isSafeArea = (value: string): boolean => /^safe(-\d+(\.\d+)?)?$/.test(value)

const twMerge = extendTailwindMerge({
  extend: {
    theme: {
      shadow: ['pop'],
      animate: ['pulse-soft'],
      spacing: ['control', 'control-sm', 'header', 'icon'],
      text: ['control-sm'],
      container: ['page-narrow', 'page-medium', 'page-wide'],
    },
    classGroups: {
      pt: [{ pt: [isSafeArea] }],
      pb: [{ pb: [isSafeArea] }],
      pl: [{ pl: [isSafeArea] }],
      pr: [{ pr: [isSafeArea] }],
    },
  },
  override: {
    conflictingClassGroups: {
      'font-size': [],
    },
  },
})

function join(parts: ClassValue[]): string {
  const out: string[] = []
  const walk = (p: ClassValue): void => {
    if (!p) return
    if (Array.isArray(p)) p.forEach(walk)
    else out.push(p)
  }
  parts.forEach(walk)
  return out.join(' ')
}

/** 拼 class；同一类属性冲突时后写的生效（调用方的 `className` 放在最后）。 */
export function cn(...parts: ClassValue[]): string {
  return twMerge(join(parts))
}

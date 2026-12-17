// 导航行的样式：左栏的行和设置外壳（SettingsShell）的导航共用（web/DESIGN.md「组件约定」当前项、设置外壳）。
import { cn } from './cn'

/** 按下时的反馈（悬停之外再深一档，触屏上没有悬停，只有这个）。 */
export const navPress = 'active:bg-fg/15'

/**
 * 当前页那一行（`aria-current="page"`）：浅强调色底、最亮的一档文字。强制颜色模式（Windows 高对比度）会去掉背景，再画一圈细框，不然看不出是哪一行。
 */
export const navHere = 'bg-accent-subtle text-fg-strong forced-colors:outline-1 forced-colors:-outline-offset-1'

/** 导航行：至少一个常规控件高（--control-h：细指针 32px），触屏上至少 44px；行里的图标随 --icon-inline 变。 */
export const navRow = cn('inline-icons flex min-h-control items-center gap-2 rounded-md px-2 py-1.5 text-sm font-medium hover:bg-bg-hover [@media(pointer:coarse)]:min-h-11', navPress)

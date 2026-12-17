import type { ReactNode } from 'react'
import { Logo } from './Logo'

/**
 * 登录、配对、解锁、向导这类没有左栏的页面：Logo、卡片、卡片下面一排小链接，四页同一个排法。
 * 整组在视口里竖直方向偏上：上下两段空白按 2 : 3 分（两个 `flex-grow` 的空白块）。内容比视口高时
 * （小屏、放大字号、软键盘弹起）空白块缩到 0，页面从顶部开始排、跟着内容变高、可以滚动，不裁掉。
 * 卡片宽 24rem；`wide` 只给向导：安装命令是一整行等宽字，24rem 里放不下。
 */
export function CenterLayout({ children, footer, wide }: { children: ReactNode; footer?: ReactNode; wide?: boolean }) {
  return (
    <div className="flex min-h-dvh flex-col items-center bg-bg-subtle px-4 pt-safe-8 pb-safe-8">
      <div aria-hidden className="grow-2" />
      <div className="mb-6">
        <Logo className="text-lg" />
      </div>
      <main className={`w-full ${wide ? 'max-w-2xl' : 'max-w-sm'}`}>
        {children}
        {footer ? <div className="mt-4 flex flex-wrap items-center justify-center gap-x-5 gap-y-2">{footer}</div> : null}
      </main>
      <div aria-hidden className="grow-3" />
    </div>
  )
}

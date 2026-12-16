// 管理页过滤条里开 / 关一个条件（或选一个预设）的按钮：`aria-pressed` 表示状态，选中时不只靠颜色（加粗 + 边框）。
import type { ReactNode } from 'react'
import { cn } from '@/ui/cn'

export function FilterToggle({ on, onChange, children, testId }: { on: boolean; onChange: (v: boolean) => void; children: ReactNode; testId: string }) {
  return (
    <button
      type="button"
      aria-pressed={on}
      onClick={() => onChange(!on)}
      data-testid={testId}
      className={cn('inline-flex h-control items-center gap-1.5 rounded-md border px-3 text-sm whitespace-nowrap transition-colors', on ? 'border-accent bg-accent-subtle font-medium text-fg' : 'border-border-strong text-fg-muted hover:bg-bg-hover hover:text-fg')}
    >
      {children}
    </button>
  )
}

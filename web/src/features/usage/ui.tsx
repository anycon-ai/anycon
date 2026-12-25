import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import type { UsageWindow } from '@/protocol'
import { cn } from '@/ui/cn'
import { limitLabel, limitValue, USAGE_DANGER, USAGE_WARNING, usagePercent } from './model'

const barTone = (percent: number): string => (percent >= USAGE_DANGER ? 'bg-danger' : percent >= USAGE_WARNING ? 'bg-warning' : 'bg-accent')

/** 进度条里填充的那一段：75% 起警告色，90% 起危险色，超过 100% 画满。 */
function Fill({ percent }: { percent: number }) {
  return <div className={cn('h-full rounded-full forced-colors:bg-[Highlight]', barTone(percent))} style={{ width: `${Math.min(100, percent)}%` }} />
}

/** 名称在左、数值在右，下面一条进度条。放不下时数值折到下一行。 */
export function MeterRow({ label, percent, testId, valueTitle, className, children }: { label: string; percent: number; testId: string; valueTitle?: string; className?: string; children: ReactNode }) {
  return (
    <div className={cn('py-1.5 text-sm', className)} data-testid={testId} data-percent={percent}>
      <div className="flex flex-wrap items-center justify-between gap-x-3">
        <span className="font-medium">{label}</span>
        <span className="ml-auto text-right text-fg-subtle tabular-nums" title={valueTitle} data-testid={`${testId}-value`}>
          {children}
        </span>
      </div>
      <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-bg-muted" role="progressbar" aria-label={label} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.min(100, percent)}>
        <Fill percent={percent} />
      </div>
    </div>
  )
}

/** 一个账号用量窗口：进度条加「百分比 · 恢复时间」，悬停看完整的日期和时间。 */
export function LimitRow({ limit, now, testId, className }: { limit: UsageWindow; now: number; testId: string; className?: string }) {
  const { t, i18n } = useTranslation()
  const value = limitValue(t, i18n.language, limit, now)
  return (
    <MeterRow label={limitLabel(t, limit)} percent={usagePercent(limit)} testId={testId} valueTitle={value.full} className={className}>
      {value.short}
    </MeterRow>
  )
}

export const limitKey = (w: UsageWindow): string => `${w.model ?? ''}:${w.window_minutes ?? ''}`

/** 图标下面的一条短线：这个 agent 用得最多的账号级窗口。只给眼睛比较用，文字由按钮的说明给。 */
export function UsageTick({ limit, className }: { limit: UsageWindow; className?: string }) {
  const percent = usagePercent(limit)
  return (
    <span className={cn('block h-[3px] w-5 overflow-hidden rounded-full bg-fg-subtle/25', className)} aria-hidden data-testid="usage-tick" data-percent={percent}>
      <Fill percent={percent} />
    </span>
  )
}

/** 一行文字写完一个 agent 的几个窗口（模型弹层里 agent 名字下面）：快用完的换颜色并写出恢复时间。 */
export function UsageLine({ limits, now, testId }: { limits: readonly UsageWindow[]; now: number; testId: string }) {
  const { t, i18n } = useTranslation()
  return (
    <ul className="flex flex-wrap gap-x-3 text-xs text-fg-subtle tabular-nums" data-testid={testId}>
      {limits.map((w) => {
        const percent = usagePercent(w)
        const value = limitValue(t, i18n.language, w, now)
        return (
          <li key={limitKey(w)} title={value.full} className={percent >= USAGE_DANGER ? 'text-danger' : percent >= USAGE_WARNING ? 'text-warning' : undefined}>
            {limitLabel(t, w)} {percent >= USAGE_WARNING ? value.short : `${percent}%`}
          </li>
        )
      })}
    </ul>
  )
}

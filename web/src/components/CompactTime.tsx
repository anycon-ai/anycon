import { useTranslation } from 'react-i18next'
import { useMinuteClock } from '@/lib/clock'
import { formatDateTime, formatRelative, formatRelativeCompact } from '@/lib/format'
import { cn } from '@/ui/cn'

/**
 * 作为一项元信息的时间（会话行尾的最后活动、项目卡片的最近修改；web/DESIGN.md「会话列表行」「左栏」）：
 * 看得见的是紧凑写法（「5 分」「昨天」「12/3」），
 * 悬停提示是完整的日期时间；读屏听到的是完整的相对时间（「5 分钟前」）。跟着全局的分钟时钟走，不是每行一个定时器。
 * `visuallyHidden`：行尾有标记时时间让位，只留给读屏。
 */
export function CompactTime({ ts, className, visuallyHidden, testId }: { ts: number; className?: string; visuallyHidden?: boolean; testId?: string }) {
  const { i18n } = useTranslation()
  const now = useMinuteClock()
  const lang = i18n.language
  const spoken = <span className="sr-only">{formatRelative(ts, lang, Math.max(now, ts))}</span>
  if (visuallyHidden) return spoken
  return (
    <>
      <time dateTime={new Date(ts).toISOString()} title={formatDateTime(ts, lang)} aria-hidden className={cn('shrink-0 text-xs text-fg-muted tabular-nums', className)} data-testid={testId}>
        {formatRelativeCompact(ts, lang, Math.max(now, ts))}
      </time>
      {spoken}
    </>
  )
}

// 管理页的一张趋势图：从 `GET /api/admin/series` 的采样里取一两个字段，画在「过去 24 小时 / 7 天 / 30 天」到现在的时间轴上。
// 在线计数是桶里的最大值，计数器是桶里的增量之和（ADR-68 第 6 条）；hub 停着的时段没有采样，图上是断开的。
import { useTranslation } from 'react-i18next'
import type { ApiAdminSample, ApiAdminSeries, SeriesRange } from '@/api/types'
import { LineChart } from '@/ui/LineChart'
import { Skeleton } from '@/ui/Misc'

export const RANGE_MS: Record<SeriesRange, number> = { '24h': 24 * 3_600_000, '7d': 7 * 86_400_000, '30d': 30 * 86_400_000 }
/** hub 在各范围下的步长（ADR-68 第 6 条）；响应里的 `step_ms` 优先。 */
const DEFAULT_STEP_MS: Record<SeriesRange, number> = { '24h': 5 * 60_000, '7d': 3_600_000, '30d': 4 * 3_600_000 }

export type SampleKey = Exclude<keyof ApiAdminSample, 'ts_ms'>

export function TrendChart({ title, data, range, keys, now, testId, loading }: { title: string; data: ApiAdminSeries | undefined; range: SeriesRange; keys: readonly SampleKey[]; now: number; testId: string; loading?: boolean }) {
  const { t, i18n } = useTranslation()
  if (loading && !data)
    return (
      <div className="space-y-2">
        <p className="text-sm font-medium">{title}</p>
        <Skeleton className="h-40" />
      </div>
    )
  const lang = i18n.language
  const tick = (ts: number): string => (range === '24h' ? new Date(ts).toLocaleTimeString(lang, { hour: '2-digit', minute: '2-digit' }) : new Date(ts).toLocaleDateString(lang, { month: 'short', day: 'numeric' }))
  const full = (ts: number): string => new Date(ts).toLocaleString(lang, { dateStyle: 'medium', timeStyle: 'short' })
  return (
    <LineChart
      title={title}
      testId={testId}
      series={keys.map((k) => ({ key: k, label: t(`admin.series.${k}`) }))}
      points={(data?.points ?? []).map((p) => ({ ts: p.ts_ms, values: keys.map((k) => p[k]) }))}
      stepMs={data?.step_ms ?? DEFAULT_STEP_MS[range]}
      domain={[now - RANGE_MS[range], now]}
      formatTick={tick}
      formatTime={full}
    />
  )
}

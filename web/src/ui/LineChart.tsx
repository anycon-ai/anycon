// 小型折线图（管理页的趋势，ADR-68）：自己画的 SVG，不引图表库。
// - 一条 y 轴，从 0 开始；系列色只用 `chart-1` / `chart-2` 两个 token，按顺序分配；文字都用文字 token。
// - 数据里的空缺（hub 停着、那几个桶没有采样）画成断开，不连成一条线：相邻两点的间隔超过 1.5 个步长就另起一段。
// - 悬停 / 键盘（方向键、Home / End）显示那个时间点每个系列的值；图本身有可访问名称、一段文字摘要，下面可以展开成数据表。
// - 没有数据时说「还没有采样」。
import { useId, useMemo, useState, type KeyboardEvent, type PointerEvent } from 'react'
import { useTranslation } from 'react-i18next'
import { cn } from './cn'

export interface ChartSeries {
  key: string
  label: string
}

export interface ChartPoint {
  ts: number
  /** 和 `series` 一一对应。 */
  values: readonly number[]
}

/** 系列色，按顺序分配（不循环：这个组件最多两条线）。 */
const COLORS = ['var(--chart-1)', 'var(--chart-2)'] as const
export const MAX_SERIES = COLORS.length

/** viewBox 的宽高。画布用 `preserveAspectRatio="none"` 拉伸，线宽靠 `non-scaling-stroke` 保持 2px；文字不画在 SVG 里。 */
const VW = 1000
const VH = 100

/** 把按时间排好的点切成连续的几段：相邻两点隔了超过 1.5 个步长（中间有桶缺了）就断开。 */
export function splitRuns<T extends { ts: number }>(points: readonly T[], stepMs: number): T[][] {
  const runs: T[][] = []
  let cur: T[] = []
  for (const p of points) {
    const prev = cur.at(-1)
    if (prev && p.ts - prev.ts > stepMs * 1.5) {
      runs.push(cur)
      cur = []
    }
    cur.push(p)
  }
  if (cur.length > 0) runs.push(cur)
  return runs
}

/** y 轴的上限：不小于最大值的 1 / 2 / 5 × 10ⁿ；全是 0 时是 1。 */
export function niceMax(v: number): number {
  if (!(v > 0)) return 1
  const mag = 10 ** Math.floor(Math.log10(v))
  for (const m of [1, 2, 5, 10]) if (m * mag >= v) return m * mag
  return 10 * mag
}

/** 离 `ts` 最近的点的下标；没有点是 -1。 */
export function nearestIndex(points: readonly { ts: number }[], ts: number): number {
  let best = -1
  let dist = Infinity
  points.forEach((p, i) => {
    const d = Math.abs(p.ts - ts)
    if (d < dist) {
      dist = d
      best = i
    }
  })
  return best
}

export function LineChart({
  title,
  series,
  points,
  stepMs,
  domain,
  formatTick,
  formatTime,
  testId,
  className,
}: {
  title: string
  series: readonly ChartSeries[]
  points: readonly ChartPoint[]
  stepMs: number
  /** x 轴的范围（毫秒）：比如「过去 24 小时」到现在，开头和结尾缺的数据也看得出来。 */
  domain: readonly [number, number]
  /** x 轴刻度的文字（短）。 */
  formatTick: (ts: number) => string
  /** 悬停和数据表里的时间（完整）。 */
  formatTime: (ts: number) => string
  testId?: string
  className?: string
}) {
  const { t, i18n } = useTranslation()
  const id = useId()
  const [active, setActive] = useState<number | null>(null)
  const nf = useMemo(() => new Intl.NumberFormat(i18n.language), [i18n.language])
  const shown = series.slice(0, MAX_SERIES)
  const [start, end] = domain
  const span = Math.max(1, end - start)
  const max = niceMax(Math.max(0, ...points.flatMap((p) => p.values.slice(0, shown.length))))
  const x = (ts: number): number => ((ts - start) / span) * VW
  const y = (v: number): number => VH - (Math.max(0, v) / max) * VH
  const runs = useMemo(() => splitRuns(points, stepMs), [points, stepMs])
  const ticks = max >= 2 ? [max, max / 2, 0] : [max, 0]

  if (points.length === 0)
    return (
      <figure className={cn('space-y-2', className)} data-testid={testId} data-empty="true">
        <figcaption className="text-sm font-medium">{title}</figcaption>
        <div className="grid h-40 place-items-center rounded-md border border-dashed border-border px-4 text-center">
          <div>
            <p className="text-sm text-fg-muted">{t('chart.empty')}</p>
            <p className="mt-1 text-xs text-fg-subtle">{t('chart.emptyHint')}</p>
          </div>
        </div>
      </figure>
    )

  const last = points.at(-1)!
  const peaks = shown.map((_, si) => Math.max(...points.map((p) => p.values[si] ?? 0)))
  const summary = t('chart.summary', {
    count: points.length,
    from: formatTime(points[0]!.ts),
    to: formatTime(last.ts),
    latest: shown.map((s, si) => `${s.label} ${nf.format(last.values[si] ?? 0)}`).join(', '),
    peak: shown.map((s, si) => `${s.label} ${nf.format(peaks[si] ?? 0)}`).join(', '),
  })

  const pick = (e: PointerEvent<HTMLDivElement>): void => {
    const r = e.currentTarget.getBoundingClientRect()
    if (r.width <= 0) return
    setActive(nearestIndex(points, start + ((e.clientX - r.left) / r.width) * span))
  }
  const onKey = (e: KeyboardEvent<HTMLDivElement>): void => {
    const n = points.length
    const cur = active ?? n - 1
    const next = e.key === 'ArrowLeft' ? cur - 1 : e.key === 'ArrowRight' ? cur + 1 : e.key === 'Home' ? 0 : e.key === 'End' ? n - 1 : null
    if (next === null) return
    e.preventDefault()
    setActive(Math.min(n - 1, Math.max(0, next)))
  }
  const hit = active !== null ? points[active] : undefined
  const hitX = hit ? (x(hit.ts) / VW) * 100 : 0

  return (
    <figure className={cn('space-y-2', className)} data-testid={testId}>
      <figcaption className="flex flex-wrap items-center justify-between gap-x-4 gap-y-1">
        <span className="text-sm font-medium" id={`${id}-title`}>
          {title}
        </span>
        {shown.length > 1 ? (
          <span className="flex flex-wrap gap-x-3 text-xs text-fg-muted" data-testid={testId ? `${testId}-legend` : undefined}>
            {shown.map((s, si) => (
              <span key={s.key} className="inline-flex items-center gap-1.5">
                <span aria-hidden className="inline-block h-0.5 w-3 rounded-full" style={{ background: COLORS[si] }} />
                {s.label}
              </span>
            ))}
          </span>
        ) : null}
      </figcaption>
      <div className="flex gap-2">
        <div aria-hidden className="relative h-40 w-10 shrink-0 text-right text-[0.6875rem] tabular-nums text-fg-subtle">
          {ticks.map((v) => (
            <span key={v} className="absolute right-0 -translate-y-1/2" style={{ top: `${(1 - v / max) * 100}%` }}>
              {nf.format(v)}
            </span>
          ))}
        </div>
        <div className="min-w-0 flex-1">
          <div
            role="group"
            tabIndex={0}
            aria-labelledby={`${id}-title`}
            aria-describedby={`${id}-summary`}
            className="relative h-40 touch-pan-y rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-accent/40"
            onPointerMove={pick}
            onPointerDown={pick}
            onPointerLeave={() => setActive(null)}
            onKeyDown={onKey}
            onFocus={() => setActive((a) => a ?? points.length - 1)}
            onBlur={() => setActive(null)}
            data-testid={testId ? `${testId}-plot` : undefined}
          >
            <svg viewBox={`0 0 ${VW} ${VH}`} preserveAspectRatio="none" className="absolute inset-0 size-full overflow-visible" aria-hidden>
              {ticks.map((v) => (
                <line key={v} x1={0} x2={VW} y1={y(v)} y2={y(v)} stroke="var(--border)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
              ))}
              {shown.map((s, si) =>
                runs.map((run, ri) => {
                  const d = run.map((p, i) => `${i === 0 ? 'M' : 'L'}${x(p.ts).toFixed(2)} ${y(p.values[si] ?? 0).toFixed(2)}`).join(' ')
                  // 只有一个点的段：零长度的线段加圆头，画成一个点
                  const line = run.length === 1 ? `${d} h0.01` : d
                  const area = si === 0 && run.length > 1 ? `${d} L${x(run.at(-1)!.ts).toFixed(2)} ${VH} L${x(run[0]!.ts).toFixed(2)} ${VH} Z` : null
                  return (
                    <g key={`${s.key}-${ri}`} data-run={ri} data-series={s.key}>
                      {area ? <path d={area} fill={COLORS[si]} fillOpacity={0.1} stroke="none" /> : null}
                      <path d={line} fill="none" stroke={COLORS[si]} strokeWidth={run.length === 1 ? 4 : 2} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
                    </g>
                  )
                }),
              )}
              {hit ? <line x1={x(hit.ts)} x2={x(hit.ts)} y1={0} y2={VH} stroke="var(--border-strong)" strokeWidth={1} vectorEffect="non-scaling-stroke" /> : null}
            </svg>
            {hit
              ? shown.map((s, si) => (
                  <span
                    key={s.key}
                    aria-hidden
                    className="pointer-events-none absolute size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full ring-2 ring-surface"
                    style={{ left: `${hitX}%`, top: `${(y(hit.values[si] ?? 0) / VH) * 100}%`, background: COLORS[si] }}
                  />
                ))
              : null}
            {hit ? (
              <div
                role="status"
                className={cn('pointer-events-none absolute top-0 z-10 min-w-32 rounded-md border border-border bg-surface px-2.5 py-1.5 text-xs shadow-[var(--shadow)]', hitX > 55 ? '-translate-x-[calc(100%+0.5rem)]' : 'translate-x-2')}
                style={{ left: `${hitX}%` }}
                data-testid={testId ? `${testId}-tooltip` : undefined}
              >
                <p className="mb-1 text-fg-muted">{formatTime(hit.ts)}</p>
                {shown.map((s, si) => (
                  <p key={s.key} className="flex items-center gap-1.5 whitespace-nowrap">
                    <span aria-hidden className="inline-block h-0.5 w-3 rounded-full" style={{ background: COLORS[si] }} />
                    <span className="font-semibold tabular-nums text-fg">{nf.format(hit.values[si] ?? 0)}</span>
                    <span className="text-fg-muted">{s.label}</span>
                  </p>
                ))}
              </div>
            ) : null}
          </div>
          <div aria-hidden className="mt-1 flex justify-between text-[0.6875rem] text-fg-subtle">
            <span>{formatTick(start)}</span>
            <span className="max-sm:hidden">{formatTick(start + span / 2)}</span>
            <span>{formatTick(end)}</span>
          </div>
        </div>
      </div>
      <p id={`${id}-summary`} className="sr-only">
        {summary}
      </p>
      <details className="text-xs">
        <summary className="cursor-pointer text-fg-muted hover:text-fg">{t('chart.showTable')}</summary>
        <div className="scroll-thin mt-2 max-h-60 overflow-auto rounded-md border border-border">
          <table className="w-full text-left tabular-nums">
            <caption className="sr-only">{title}</caption>
            <thead className="sticky top-0 bg-bg-subtle text-fg-muted">
              <tr>
                <th scope="col" className="px-2 py-1 font-medium">
                  {t('chart.time')}
                </th>
                {shown.map((s) => (
                  <th key={s.key} scope="col" className="px-2 py-1 text-right font-medium">
                    {s.label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {[...points].reverse().map((p) => (
                <tr key={p.ts} className="border-t border-border">
                  <td className="px-2 py-1 text-fg-muted">{formatTime(p.ts)}</td>
                  {shown.map((s, si) => (
                    <td key={s.key} className="px-2 py-1 text-right">
                      {nf.format(p.values[si] ?? 0)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </details>
    </figure>
  )
}

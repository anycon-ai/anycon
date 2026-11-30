// `/admin` 概览（ADR-68 第 1 条，spec/web.md § 4.10）：此刻的关键数字、依赖状态、需要注意的事项、24 小时在线曲线。
// 状态 30 秒、采样 5 分钟刷新一次（页面不可见时不刷）。「需要注意」在浏览器里按 `features/admin/health.ts` 的阈值算。
import { Link } from '@tanstack/react-router'
import { AlertTriangle, CheckCircle2 } from 'lucide-react'
import type { TFunction } from 'i18next'
import { useTranslation } from 'react-i18next'
import { useAdminSeries, useAdminStatus } from '@/api/admin'
import { describeError } from '@/lib/errors'
import { formatRelative } from '@/lib/format'
import { useNow } from '@/lib/useNow'
import { Card, SectionTitle, Skeleton } from '@/ui/Misc'
import { attentionItems, type AttentionItem } from '@/features/admin/health'
import { DependencyChip, dependencyName, StatTile } from '@/features/admin/StatusParts'
import { TrendChart } from '@/features/admin/TrendChart'

function attentionText(t: TFunction, item: AttentionItem, lang: string, now: number): string {
  switch (item.kind) {
    case 'database_down':
      return t('admin.attention.database_down')
    case 'dependency_failing':
      return t('admin.attention.dependency_failing', { name: dependencyName(t, item.name), when: formatRelative(item.at, lang, now) })
    default:
      return t(`admin.attention.${item.kind}`, { count: item.count, threshold: item.threshold })
  }
}

/** 每条事项去哪里看细节。 */
function attentionLink(item: AttentionItem): { to: string; search?: Record<string, unknown> } | null {
  if (item.kind === 'login_fail') return { to: '/admin/audit', search: { event: 'login_fail' } }
  if (item.kind === 'database_down' || item.kind === 'dependency_failing' || item.kind === 'rate_limited' || item.kind === 'quota_rejected') return { to: '/admin/system' }
  return null
}

export function OverviewPage() {
  const { t, i18n } = useTranslation()
  const status = useAdminStatus()
  const series = useAdminSeries('24h')
  // 「过去 24 小时」的时间轴和「最近一小时」的窗口跟着采样的刷新走
  const now = useNow(60_000)
  const s = status.data
  const items = s ? attentionItems(s, series.data?.points ?? [], now) : []

  return (
    <div className="space-y-6" data-testid="admin-overview">
      <h1 className="text-xl font-semibold">{t('admin.nav.overview')}</h1>
      {status.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(status.error, t)}
        </p>
      ) : null}
      {s ? (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4" data-testid="admin-overview-stats">
          <StatTile label={t('admin.overview.onlineAccounts')} value={s.online.accounts} testId="admin-stat-online-accounts" to={{ to: '/admin/accounts', search: { online: 1 } }} />
          <StatTile label={t('admin.overview.onlineNodes')} value={s.online.daemons} testId="admin-stat-online-nodes" />
          <StatTile label={t('admin.overview.onlineDevices')} value={s.online.devices} testId="admin-stat-online-devices" />
          <StatTile label={t('admin.overview.totalAccounts')} value={s.accounts.total} testId="admin-stat-accounts" to={{ to: '/admin/accounts' }} />
          <StatTile label={t('admin.overview.new24h')} value={s.accounts.new_24h} testId="admin-stat-new-24h" />
          <StatTile label={t('admin.overview.new7d')} value={s.accounts.new_7d} testId="admin-stat-new-7d" />
          <StatTile label={t('admin.overview.suspended')} value={s.accounts.suspended} testId="admin-stat-suspended" to={{ to: '/admin/accounts', search: { status: 'suspended' } }} />
        </div>
      ) : status.isLoading ? (
        <Skeleton className="h-40" />
      ) : null}

      {s ? (
        <div className="grid gap-6 lg:grid-cols-2">
          <section data-testid="admin-attention">
            <SectionTitle>{t('admin.attention.title')}</SectionTitle>
            {items.length === 0 ? (
              <p className="flex items-center gap-2 text-sm text-fg-muted" data-testid="admin-attention-none">
                <CheckCircle2 className="size-4 text-success" aria-hidden />
                {t('admin.attention.none')}
              </p>
            ) : (
              <Card>
                <ul className="divide-y divide-border">
                  {items.map((item, i) => {
                    const link = attentionLink(item)
                    const danger = item.kind === 'database_down' || item.kind === 'dependency_failing'
                    return (
                      <li key={`${item.kind}-${i}`} className="flex items-start gap-2 px-4 py-2.5 text-sm" data-testid={`admin-attention-${item.kind}`}>
                        <AlertTriangle className={danger ? 'mt-0.5 size-4 shrink-0 text-danger' : 'mt-0.5 size-4 shrink-0 text-warning'} aria-label={danger ? t('admin.attention.error') : t('admin.attention.warning')} />
                        <span className="min-w-0 flex-1">{attentionText(t, item, i18n.language, now)}</span>
                        {link ? (
                          <Link to={link.to} search={link.search as never} className="shrink-0 text-xs text-accent-text hover:underline">
                            {t('admin.attention.details')}
                          </Link>
                        ) : null}
                      </li>
                    )
                  })}
                </ul>
              </Card>
            )}
          </section>
          <section data-testid="admin-overview-deps">
            <SectionTitle>{t('admin.deps.title')}</SectionTitle>
            <Card>
              <ul className="divide-y divide-border">
                {s.dependencies.map((d) => (
                  <li key={d.name} className="flex items-center justify-between gap-3 px-4 py-2 text-sm" data-testid={`admin-dep-${d.name}`}>
                    <span>{dependencyName(t, d.name)}</span>
                    <DependencyChip dep={d} />
                  </li>
                ))}
              </ul>
            </Card>
          </section>
        </div>
      ) : null}

      <section>
        <Card className="p-4">
          <TrendChart title={t('admin.charts.online24h')} data={series.data} range="24h" keys={['online_accounts', 'online_devices']} now={now} testId="admin-chart-online" loading={series.isLoading} />
        </Card>
        {series.isError ? (
          <p role="alert" className="mt-2 text-sm text-danger">
            {describeError(series.error, t)}
          </p>
        ) : null}
      </section>
    </div>
  )
}

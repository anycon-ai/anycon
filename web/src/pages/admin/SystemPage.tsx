// `/admin/system`（ADR-68 第 1、5、7 条，spec/web.md § 4.10）：分组的运行状态（实例、连接、账号、存储）、依赖（状态和最近一次成功 /
// 失败的时间）、从启动算起的计数器、在线客户端的版本分布、只读的生效配置，以及 24 小时 / 7 天 / 30 天的趋势。
// 状态 30 秒、采样 5 分钟刷新一次。客户端自报的版本号只当纯文本显示。
import { useState } from 'react'
import type { TFunction } from 'i18next'
import { useTranslation } from 'react-i18next'
import { useAdminSeries, useAdminStatus } from '@/api/admin'
import type { ApiAdminCounters, ApiAdminStatus, SeriesRange } from '@/api/types'
import { methodLabel } from '@/features/admin/AccountOverview'
import { DependencyChip, dependencyName, KvCard } from '@/features/admin/StatusParts'
import { TrendChart } from '@/features/admin/TrendChart'
import { describeError } from '@/lib/errors'
import { formatBytes, formatDateTime, formatDuration } from '@/lib/format'
import { useNow } from '@/lib/useNow'
import { Card, Chip, Segmented, SectionTitle, Skeleton } from '@/ui/Misc'

const COUNTER_KEYS = [
  'login_ok',
  'login_fail',
  'accounts_created',
  'ws_auth_fail',
  'rate_limited',
  'quota_rejected',
  'envelopes_forwarded',
  'envelopes_undelivered',
  'emails_sent',
  'emails_failed',
  'pushes_sent',
  'pushes_failed',
] as const satisfies readonly (keyof ApiAdminCounters)[]

const RANGES: readonly SeriesRange[] = ['24h', '7d', '30d']

function yesNo(t: TFunction, v: boolean): string {
  return v ? t('common.yes') : t('common.no')
}

function StatusCards({ s }: { s: ApiAdminStatus }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const nf = new Intl.NumberFormat(lang)
  const n = (v: number): string => nf.format(v)
  const when = (ms: number | null | undefined): string => (typeof ms === 'number' ? formatDateTime(ms, lang) : t('admin.system.never'))
  const c = s.config
  return (
    <div className="grid gap-4 md:grid-cols-2" data-testid="admin-status">
      <KvCard
        title={t('admin.system.instance')}
        testId="admin-system-instance"
        rows={[
          [t('admin.system.mode'), s.instance.mode, 'mode'],
          [t('admin.system.version'), <span className="font-mono text-xs">{s.instance.version}</span>, 'version'],
          [t('admin.system.started'), formatDateTime(s.instance.started_at_ms, lang), 'started'],
          [t('admin.system.uptime'), formatDuration(s.instance.uptime_ms), 'uptime'],
        ]}
      />
      <KvCard
        title={t('admin.system.connections')}
        testId="admin-system-online"
        rows={[
          [t('admin.system.online.connections'), n(s.online.connections), 'online-connections'],
          [t('admin.system.online.devices'), n(s.online.devices), 'online-devices'],
          [t('admin.system.online.accounts'), n(s.online.accounts), 'online-accounts'],
          [t('admin.system.online.accounts_with_client'), n(s.online.accounts_with_client), 'online-accounts-with-client'],
          [t('admin.system.online.daemons'), n(s.online.daemons), 'online-daemons'],
          [t('admin.system.online.clients'), n(s.online.clients), 'online-clients'],
          [t('admin.system.online.active_1m'), n(s.online.active_1m), 'online-active-1m'],
          [t('admin.system.online.pairing_in_progress'), n(s.online.pairing_in_progress), 'online-pairing'],
          [t('admin.system.online.previews'), n(s.online.previews), 'online-previews'],
        ]}
      />
      <KvCard
        title={t('admin.system.accounts')}
        testId="admin-system-accounts"
        rows={[
          [t('admin.system.accountsTotal'), n(s.accounts.total), 'accounts-total'],
          [t('admin.system.accountsSuspended'), n(s.accounts.suspended), 'accounts-suspended'],
          ...(s.instance.mode === 'multi' ? [[t('admin.system.accountsCustomQuota'), n(s.accounts.custom_quota), 'accounts-custom-quota'] as const] : []),
          [t('admin.system.accountsNew24h'), n(s.accounts.new_24h), 'accounts-new-24h'],
          [t('admin.system.accountsNew7d'), n(s.accounts.new_7d), 'accounts-new-7d'],
          [t('admin.system.accountsNew30d'), n(s.accounts.new_30d), 'accounts-new-30d'],
        ]}
      />
      <KvCard
        title={t('admin.system.storage')}
        testId="admin-system-storage"
        rows={[
          [t('admin.system.backend'), s.storage.backend === 'postgres' ? 'PostgreSQL' : s.storage.backend === 'sqlite' ? 'SQLite' : s.storage.backend, 'backend'],
          [t('admin.system.dbSize'), formatBytes(s.storage.db_size_bytes), 'db-size'],
          [t('admin.system.devices'), n(s.storage.devices), 'devices'],
          [t('admin.system.auditRows'), n(s.storage.audit_rows), 'audit-rows'],
          [t('admin.system.queue'), yesNo(t, s.storage.queue_enabled), 'queue'],
        ]}
      />
      <Card className="min-w-0 md:col-span-2" testId="admin-system-deps">
        <h2 className="border-b border-border px-4 py-2.5 text-sm font-medium">{t('admin.deps.title')}</h2>
        <div className="scroll-thin overflow-x-auto">
          <table className="w-full min-w-[32rem] text-left text-sm">
            <thead className="text-xs text-fg-subtle">
              <tr>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.deps.name')}
                </th>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.deps.stateLabel')}
                </th>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.deps.lastOk')}
                </th>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.deps.lastError')}
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {s.dependencies.map((d) => (
                <tr key={d.name} data-testid={`admin-dep-${d.name}`}>
                  <th scope="row" className="px-4 py-2 text-left font-normal">
                    {dependencyName(t, d.name)}
                  </th>
                  <td className="px-4 py-2">
                    <DependencyChip dep={d} />
                  </td>
                  <td className="px-4 py-2 text-fg-muted">{d.name === 'database' ? t('admin.deps.checkedNow') : when(d.last_ok_ms)}</td>
                  <td className="px-4 py-2 text-fg-muted">{d.name === 'database' ? '—' : when(d.last_error_ms)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <p className="border-t border-border px-4 py-2 text-xs text-fg-subtle">{t('admin.deps.hint')}</p>
      </Card>
      <KvCard title={t('admin.system.counters')} testId="admin-system-counters" rows={COUNTER_KEYS.map((k) => [t(`admin.series.${k}`), n(s.counters[k]), `counter-${k}`] as const)}>
        <p className="border-t border-border px-4 py-2 text-xs text-fg-subtle">{t('admin.system.countersHint')}</p>
      </KvCard>
      <Card className="min-w-0" testId="admin-system-versions">
        <h2 className="border-b border-border px-4 py-2.5 text-sm font-medium">{t('admin.system.versions')}</h2>
        {s.client_versions.items.length === 0 && s.client_versions.other === 0 ? (
          <p className="px-4 py-3 text-sm text-fg-subtle">{t('admin.system.versionsNone')}</p>
        ) : (
          <table className="w-full text-left text-sm">
            <thead className="text-xs text-fg-subtle">
              <tr>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.system.versionKind')}
                </th>
                <th scope="col" className="px-4 py-2 font-medium">
                  {t('admin.system.version')}
                </th>
                <th scope="col" className="px-4 py-2 text-right font-medium">
                  {t('admin.system.versionCount')}
                </th>
              </tr>
            </thead>
            <tbody className="divide-y divide-border">
              {s.client_versions.items.map((v) => (
                <tr key={`${v.kind}\u0000${v.version}`}>
                  <td className="px-4 py-1.5">{v.kind}</td>
                  {/* 客户端自报的字符串：只当文本 */}
                  <td className="max-w-48 truncate px-4 py-1.5 font-mono text-xs" title={v.version}>
                    {v.version}
                  </td>
                  <td className="px-4 py-1.5 text-right tabular-nums">{n(v.count)}</td>
                </tr>
              ))}
              {s.client_versions.other > 0 ? (
                <tr>
                  <td className="px-4 py-1.5 text-fg-muted" colSpan={2}>
                    {t('admin.system.versionsOther')}
                  </td>
                  <td className="px-4 py-1.5 text-right tabular-nums">{n(s.client_versions.other)}</td>
                </tr>
              ) : null}
            </tbody>
          </table>
        )}
        <p className="border-t border-border px-4 py-2 text-xs text-fg-subtle">{t('admin.system.versionsHint')}</p>
      </Card>
      <KvCard
        title={t('admin.system.config')}
        testId="admin-system-config"
        rows={[
          [
            t('admin.system.loginMethods'),
            <span className="inline-flex flex-wrap justify-end gap-1">
              {c.login_methods.map((m) => (
                <Chip key={m}>{methodLabel(t, m)}</Chip>
              ))}
            </span>,
            'login-methods',
          ],
          ...(c.quota_defaults
            ? [
                [
                  t('admin.system.quotaDefaults'),
                  c.quota_defaults.daily_pairings === null
                    ? t('admin.system.quotaDefaultsValueNoPairingLimit', { devices: c.quota_defaults.devices, daemons: c.quota_defaults.daemons, connections: c.quota_defaults.connections })
                    : t('admin.system.quotaDefaultsValue', { devices: c.quota_defaults.devices, daemons: c.quota_defaults.daemons, connections: c.quota_defaults.connections, pairings: c.quota_defaults.daily_pairings }),
                  'quota-defaults',
                ] as const,
              ]
            : []),
          [t('admin.system.preview'), yesNo(t, c.preview_enabled), 'preview'],
          [t('admin.system.supportEmail'), yesNo(t, c.support_email_set), 'support-email'],
          ...(c.admin_emails !== undefined ? [[t('admin.system.adminEmails'), n(c.admin_emails), 'admin-emails'] as const] : []),
          [t('admin.system.auditRetention'), t('admin.system.days', { count: c.audit_retention_days }), 'audit-retention'],
          [t('admin.system.sampleRetention'), t('admin.system.days', { count: c.sample_retention_days }), 'sample-retention'],
          [t('admin.system.metrics'), yesNo(t, c.metrics_enabled), 'metrics'],
        ]}
      />
    </div>
  )
}

export function SystemPage() {
  const { t } = useTranslation()
  const [range, setRange] = useState<SeriesRange>('24h')
  const status = useAdminStatus()
  const series = useAdminSeries(range)
  const now = useNow(60_000)
  const chart = (title: string, keys: Parameters<typeof TrendChart>[0]['keys'], testId: string) => (
    <Card className="min-w-0 p-4">
      <TrendChart title={title} data={series.data} range={range} keys={keys} now={now} testId={testId} loading={series.isLoading} />
    </Card>
  )
  return (
    <div className="space-y-6" data-testid="admin-system">
      <h1 className="text-xl font-semibold">{t('admin.nav.system')}</h1>
      {status.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(status.error, t)}
        </p>
      ) : null}
      {status.data ? <StatusCards s={status.data} /> : status.isLoading ? <Skeleton className="h-64" /> : null}

      <section className="space-y-3" data-testid="admin-system-trends">
        <SectionTitle
          action={
            <Segmented
              size="sm"
              ariaLabel={t('admin.system.range')}
              value={range}
              onChange={setRange}
              testId="admin-range"
              options={RANGES.map((r) => ({ value: r, label: t(`admin.system.ranges.${r}`), testId: `admin-range-${r}` }))}
            />
          }
        >
          {t('admin.system.trends')}
        </SectionTitle>
        {series.isError ? (
          <p role="alert" className="text-sm text-danger">
            {describeError(series.error, t)}
          </p>
        ) : null}
        <div className="grid gap-4 lg:grid-cols-2">
          {chart(t('admin.charts.online'), ['online_accounts', 'online_devices'], 'admin-chart-online')}
          {chart(t('admin.charts.signIns'), ['login_ok', 'login_fail'], 'admin-chart-logins')}
          {chart(t('admin.charts.limits'), ['rate_limited', 'quota_rejected'], 'admin-chart-limits')}
          {chart(t('admin.charts.envelopes'), ['envelopes_forwarded', 'envelopes_undelivered'], 'admin-chart-envelopes')}
        </div>
      </section>
    </div>
  )
}

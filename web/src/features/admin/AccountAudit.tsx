// 账号详情里这个账号的审计（`GET /api/admin/audit?account=<id>`，最新的在前，「加载更多」的游标在 `X-Next-Cursor`）。
// 每行：时间、事件、`detail` 里的元数据、涉及的设备 id。IP 前缀和 UA 不显示（ADR-67 第 5 条）。
import { useTranslation } from 'react-i18next'
import { useAdminAudit } from '@/api/accounts'
import { describeError } from '@/lib/errors'
import { formatDateTime } from '@/lib/format'
import { Button } from '@/ui/Button'
import { Card, SectionTitle, Skeleton } from '@/ui/Misc'
import { auditDetailParts, auditEventLabel } from './audit'

export function AccountAudit({ accountId, meId }: { accountId: string; meId: string | undefined }) {
  const { t, i18n } = useTranslation()
  const audit = useAdminAudit(accountId)
  const rows = audit.data?.pages.flatMap((p) => p.items) ?? []
  return (
    <section data-testid="admin-account-audit">
      <SectionTitle>{t('admin.audit.title')}</SectionTitle>
      {audit.isLoading ? <Skeleton className="h-24" /> : null}
      {audit.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(audit.error, t)}
        </p>
      ) : null}
      {audit.data && rows.length === 0 ? <p className="text-sm text-fg-subtle">{t('admin.audit.none')}</p> : null}
      {rows.length > 0 ? (
        <Card>
          <ul className="divide-y divide-border" data-testid="admin-audit-list">
            {rows.map((e) => {
              const parts = auditDetailParts(t, e.detail, meId)
              return (
                <li key={e.id} className="flex flex-wrap items-baseline gap-x-3 gap-y-0.5 px-4 py-2.5 text-sm" data-testid={`admin-audit-${e.id}`} data-event={e.event}>
                  <span className="w-40 shrink-0 text-xs text-fg-subtle">{formatDateTime(e.ts_ms, i18n.language)}</span>
                  <span className="font-medium">{auditEventLabel(t, e.event)}</span>
                  {parts.length > 0 ? <span className="min-w-0 text-xs text-fg-muted">{parts.join(' · ')}</span> : null}
                  {e.device_id ? (
                    <span className="min-w-0 truncate font-mono text-xs text-fg-subtle" title={e.device_id}>
                      {t('admin.audit.device', { id: e.device_id.slice(0, 8) })}
                    </span>
                  ) : null}
                </li>
              )
            })}
          </ul>
        </Card>
      ) : null}
      {audit.hasNextPage ? (
        <div className="mt-3 flex justify-center">
          <Button variant="outline" loading={audit.isFetchingNextPage} onClick={() => void audit.fetchNextPage()} data-testid="admin-audit-more">
            {t('admin.accounts.loadMore')}
          </Button>
        </div>
      ) : null}
    </section>
  )
}

// 账号详情里这个账号的审计（`GET /api/admin/audit?account=<id>`，最新的在前，「加载更多」的游标在 `X-Next-Cursor`）。
// 行的渲染和全局审计页共用 `AuditList`。IP 前缀和 UA 不显示（ADR-67 第 5 条）。
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useAdminAudit } from '@/api/accounts'
import { describeError } from '@/lib/errors'
import { Button } from '@/ui/Button'
import { SectionTitle, Skeleton } from '@/ui/Misc'
import { AuditList } from './AuditList'

export function AccountAudit({ accountId, meId }: { accountId: string; meId: string | undefined }) {
  const { t } = useTranslation()
  const audit = useAdminAudit({ account: accountId })
  const rows = audit.data?.pages.flatMap((p) => p.items) ?? []
  return (
    <section data-testid="admin-account-audit">
      <SectionTitle
        action={
          <Link to="/admin/audit" search={{ account: accountId }} className="text-xs text-accent-text hover:underline" data-testid="admin-account-audit-all">
            {t('admin.audit.openInAudit')}
          </Link>
        }
      >
        {t('admin.audit.title')}
      </SectionTitle>
      {audit.isLoading ? <Skeleton className="h-24" /> : null}
      {audit.isError ? (
        <p role="alert" className="text-sm text-danger">
          {describeError(audit.error, t)}
        </p>
      ) : null}
      {audit.data && rows.length === 0 ? <p className="text-sm text-fg-subtle">{t('admin.audit.none')}</p> : null}
      {rows.length > 0 ? <AuditList rows={rows} meId={meId} /> : null}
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

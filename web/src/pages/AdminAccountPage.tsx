import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useAdminAccount } from '@/api/accounts'
import { ApiError } from '@/api/client'
import { useMe } from '@/api/queries'
import { PageHeader } from '@/components/PageHeader'
import { AccountAudit } from '@/features/admin/AccountAudit'
import { AccountDevices } from '@/features/admin/AccountDevices'
import { AccountOverview } from '@/features/admin/AccountOverview'
import { AccountQuota } from '@/features/admin/AccountQuota'
import { describeError } from '@/lib/errors'
import { EmptyState, Skeleton } from '@/ui/Misc'

/**
 * `/admin/accounts/:id`：一个账号的详情和处置（spec/web.md § 4.10，ADR-67）。从 `/admin` 的账号列表点进来。
 * 上面是账号行、停用信息、登录方式、浏览器会话的个数和操作；下面是设备、配额（只在 `multi`）和这个账号的审计。
 * 只有元数据：没有设备的 IP 前缀，浏览器会话只有个数。
 */
export function AdminAccountPage({ id }: { id: string }) {
  const { t } = useTranslation()
  const me = useMe()
  const isAdmin = me.data?.is_admin ?? false
  const detail = useAdminAccount(id, isAdmin)
  const name = detail.data?.account.display_name
  const header = <PageHeader crumbs={[{ label: t('admin.title'), to: { to: '/admin' } }, { label: name ?? t('admin.account.title') }]} showNodeStatus={false} />

  if (me.data && !isAdmin)
    return (
      <>
        {header}
        <EmptyState title={t('admin.forbiddenTitle')}>{t('admin.forbiddenBody')}</EmptyState>
      </>
    )

  const notFound = detail.error instanceof ApiError && detail.error.status === 404
  return (
    <>
      {header}
      <div className="scroll-thin min-h-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-3xl space-y-8 p-4 md:p-6">
          {detail.isLoading || (me.isLoading && !detail.data) ? <Skeleton className="h-48" /> : null}
          {notFound ? (
            <EmptyState
              title={t('admin.account.notFoundTitle')}
              action={
                <Link to="/admin" className="text-sm text-accent-text hover:underline">
                  {t('admin.account.backToList')}
                </Link>
              }
            >
              {t('admin.account.notFoundBody')}
            </EmptyState>
          ) : detail.isError ? (
            <p role="alert" className="text-sm text-danger">
              {describeError(detail.error, t)}
            </p>
          ) : null}
          {detail.data ? (
            <>
              <AccountOverview detail={detail.data} meId={me.data?.id} />
              <AccountDevices accountId={detail.data.account.id} devices={detail.data.devices} self={detail.data.account.id === me.data?.id} />
              {detail.data.quota ? <AccountQuota accountId={detail.data.account.id} quota={detail.data.quota} /> : null}
              <AccountAudit accountId={detail.data.account.id} meId={me.data?.id} />
            </>
          ) : null}
        </div>
      </div>
    </>
  )
}

import { useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useAdminAccount } from '@/api/accounts'
import { ApiError } from '@/api/client'
import { useMe } from '@/api/queries'
import { AccountAudit } from '@/features/admin/AccountAudit'
import { AccountDevices } from '@/features/admin/AccountDevices'
import { AccountOverview } from '@/features/admin/AccountOverview'
import { AccountQuota } from '@/features/admin/AccountQuota'
import { describeError } from '@/lib/errors'
import { EmptyState, Skeleton, Tabs } from '@/ui/Misc'

/** 详情页的四个标签；`quota` 只在 `multi`（详情里有 `quota`）。 */
export const ACCOUNT_TABS = ['overview', 'devices', 'quota', 'activity'] as const
export type AccountTab = (typeof ACCOUNT_TABS)[number]

export function parseAccountTab(v: unknown): AccountTab | undefined {
  return (ACCOUNT_TABS as readonly unknown[]).includes(v) && v !== 'overview' ? (v as AccountTab) : undefined
}

/**
 * `/admin/accounts/:id`：一个账号的详情和处置（spec/web.md § 4.10，ADR-67），分成四个标签（ADR-68 第 1 条）：
 * 概况（账号行、停用信息、登录方式、浏览器会话、删除）、设备、配额（只在 `multi`）、活动（这个账号的审计）。
 * 标签在地址的 `?tab=` 里（路由传 `tab` / `onTabChange`；不传就是组件自己的状态）。
 * 只有元数据：没有设备的 IP 前缀，浏览器会话只有个数。顶栏、跳转框和「只有管理员能看」在管理区的布局里。
 */
export function AdminAccountPage({ id, tab, onTabChange }: { id: string; tab?: AccountTab; onTabChange?: (tab: AccountTab) => void }) {
  const { t } = useTranslation()
  const me = useMe()
  const isAdmin = me.data?.is_admin ?? false
  const detail = useAdminAccount(id, isAdmin)
  const [ownTab, setOwnTab] = useState<AccountTab>('overview')
  const requested = onTabChange ? (tab ?? 'overview') : ownTab
  const setTab = onTabChange ?? setOwnTab

  const notFound = detail.error instanceof ApiError && detail.error.status === 404
  if (detail.isLoading || (me.isLoading && !detail.data)) return <Skeleton className="h-48" />
  if (notFound)
    return (
      <EmptyState
        title={t('admin.account.notFoundTitle')}
        action={
          <Link to="/admin/accounts" className="text-sm text-accent-text hover:underline">
            {t('admin.account.backToList')}
          </Link>
        }
      >
        {t('admin.account.notFoundBody')}
      </EmptyState>
    )
  if (detail.isError)
    return (
      <p role="alert" className="text-sm text-danger">
        {describeError(detail.error, t)}
      </p>
    )
  if (!detail.data) return null

  const d = detail.data
  const self = d.account.id === me.data?.id
  // `single` 里没有配额标签；地址里带着 `?tab=quota` 时回到概况
  const current = requested === 'quota' && !d.quota ? 'overview' : requested
  return (
    <Tabs
      value={current}
      onValueChange={(v) => setTab(v as AccountTab)}
      items={[
        { value: 'overview', label: t('admin.account.tabs.overview'), testId: 'admin-account-tab-overview', content: <AccountOverview detail={d} meId={me.data?.id} /> },
        { value: 'devices', label: t('admin.account.tabs.devices', { count: d.devices.length }), testId: 'admin-account-tab-devices', content: <AccountDevices accountId={d.account.id} devices={d.devices} self={self} /> },
        ...(d.quota ? [{ value: 'quota', label: t('admin.account.tabs.quota'), testId: 'admin-account-tab-quota', content: <AccountQuota accountId={d.account.id} quota={d.quota} /> }] : []),
        { value: 'activity', label: t('admin.account.tabs.activity'), testId: 'admin-account-tab-activity', content: <AccountAudit accountId={d.account.id} meId={me.data?.id} /> },
      ]}
    />
  )
}

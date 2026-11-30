// `/admin/accounts`：账号表（ADR-68 第 2 条）。过滤、排序、搜索词在地址的查询参数里，由路由传进来。
import { useTranslation } from 'react-i18next'
import { useConfig, useMe } from '@/api/queries'
import { AccountsSection } from '@/features/admin/AccountsSection'
import type { AccountsSearch } from '@/features/admin/search'
import { isMultiMode } from '@/lib/oauth'

export function AccountsPage({ search, onSearchChange }: { search: AccountsSearch; onSearchChange: (next: AccountsSearch) => void }) {
  const { t } = useTranslation()
  const me = useMe()
  const multi = isMultiMode(useConfig().data)
  return (
    <div className="space-y-4">
      <h1 className="text-xl font-semibold">{t('admin.accounts.title')}</h1>
      <AccountsSection meId={me.data?.id} multi={multi} search={search} onSearchChange={onSearchChange} />
    </div>
  )
}

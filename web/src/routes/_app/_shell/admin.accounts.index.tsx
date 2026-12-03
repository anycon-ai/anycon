import { createFileRoute } from '@tanstack/react-router'
import { parseAccountsSearch, type AccountsSearch } from '@/features/admin/search'
import { AccountsPage } from '@/pages/admin/AccountsPage'

export const Route = createFileRoute('/_app/_shell/admin/accounts/')({
  staticData: { title: 'admin.nav.accounts' },
  // 搜索词、过滤、排序都在地址里（spec/web.md § 4.10）：链接能分享，从账号详情返回时还在
  validateSearch: (s: Record<string, unknown>): AccountsSearch => parseAccountsSearch(s),
  component: function AdminAccounts() {
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    // 改过滤不新增历史记录：后退直接回到进来之前的页面
    return <AccountsPage search={search} onSearchChange={(next) => void navigate({ search: next, replace: true })} />
  },
})

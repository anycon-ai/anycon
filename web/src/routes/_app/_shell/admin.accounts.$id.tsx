import { createFileRoute } from '@tanstack/react-router'
import { AdminAccountPage, parseAccountTab, type AccountTab } from '@/pages/AdminAccountPage'

export const Route = createFileRoute('/_app/_shell/admin/accounts/$id')({
  staticData: { title: 'admin.account.title' },
  // `?tab=devices|quota|activity`：直达某个标签；概况不写进地址
  validateSearch: (s: Record<string, unknown>): { tab?: AccountTab } => {
    const tab = parseAccountTab(s.tab)
    return tab ? { tab } : {}
  },
  component: function AdminAccountRoute() {
    const { id } = Route.useParams()
    const { tab } = Route.useSearch()
    const navigate = Route.useNavigate()
    return <AdminAccountPage key={id} id={id} tab={tab} onTabChange={(next) => void navigate({ search: next === 'overview' ? {} : { tab: next }, replace: true })} />
  },
})

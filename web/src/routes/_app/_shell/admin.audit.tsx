import { createFileRoute } from '@tanstack/react-router'
import { parseAuditSearch, type AuditSearch } from '@/features/admin/search'
import { AuditPage } from '@/pages/admin/AuditPage'

export const Route = createFileRoute('/_app/_shell/admin/audit')({
  staticData: { title: 'admin.nav.audit' },
  // 过滤和预设都在地址里（spec/web.md § 4.10）
  validateSearch: (s: Record<string, unknown>): AuditSearch => parseAuditSearch(s),
  component: function AdminAudit() {
    const search = Route.useSearch()
    const navigate = Route.useNavigate()
    return <AuditPage search={search} onSearchChange={(next) => void navigate({ search: next, replace: true })} />
  },
})

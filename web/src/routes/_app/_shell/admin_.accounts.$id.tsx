import { createFileRoute } from '@tanstack/react-router'
import { AdminAccountPage } from '@/pages/AdminAccountPage'

// `admin_`：不嵌在 `/admin` 页面里（那一页没有子路由的出口），路径仍是 `/admin/accounts/:id`
export const Route = createFileRoute('/_app/_shell/admin_/accounts/$id')({
  component: function AdminAccountRoute() {
    const { id } = Route.useParams()
    return <AdminAccountPage id={id} />
  },
})

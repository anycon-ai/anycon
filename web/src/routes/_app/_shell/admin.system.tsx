import { createFileRoute } from '@tanstack/react-router'
import { SystemPage } from '@/pages/admin/SystemPage'

export const Route = createFileRoute('/_app/_shell/admin/system')({ staticData: { title: 'admin.nav.system' }, component: SystemPage })

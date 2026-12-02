import { createFileRoute } from '@tanstack/react-router'
import { AdminLayout } from '@/features/admin/AdminLayout'

export const Route = createFileRoute('/_app/_shell/admin')({ staticData: { title: 'admin.title' }, component: AdminLayout })

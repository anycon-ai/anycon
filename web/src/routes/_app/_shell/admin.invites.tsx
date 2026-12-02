import { createFileRoute } from '@tanstack/react-router'
import { InvitesPage } from '@/pages/admin/InvitesPage'

export const Route = createFileRoute('/_app/_shell/admin/invites')({ staticData: { title: 'admin.nav.invites' }, component: InvitesPage })

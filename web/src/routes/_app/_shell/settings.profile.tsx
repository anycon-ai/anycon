import { createFileRoute } from '@tanstack/react-router'
import { ProfilePage } from '@/pages/settings/ProfilePage'

// 「个人资料」的另一个地址：宽屏上 `/settings` 就是这一节；手机上 `/settings` 是设置的列表页，从列表点进来到这里（DESIGN.md「设置外壳」）
export const Route = createFileRoute('/_app/_shell/settings/profile')({ staticData: { title: 'settings.profile' }, component: ProfilePage })

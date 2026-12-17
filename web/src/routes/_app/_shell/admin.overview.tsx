import { createFileRoute } from '@tanstack/react-router'
import { OverviewPage } from '@/pages/admin/OverviewPage'

// 「概览」的另一个地址：宽屏上 `/admin` 就是这一节；手机上 `/admin` 是管理的列表页，从列表点进来到这里（DESIGN.md「设置外壳」）
export const Route = createFileRoute('/_app/_shell/admin/overview')({ component: OverviewPage })

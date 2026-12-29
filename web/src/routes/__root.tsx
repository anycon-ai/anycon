import { useLayoutEffect } from 'react'
import { createRootRouteWithContext, Outlet } from '@tanstack/react-router'
import type { RouterContext } from '@/router'
import { removeStaticBootSplash } from '@/components/BootSplash'
import { DocumentTitle } from '@/components/DocumentTitle'
import { ThemeEffects } from '@/components/ThemeEffects'
import { Toaster } from '@/ui/Toaster'
import { ReworkDialogHost } from '@/features/todos/ui/ReworkDialogHost'
import { RunStopDialog } from '@/features/todos/ui/RunStopDialog'

export const Route = createRootRouteWithContext<RouterContext>()({
  component: RootComponent,
})

function RootComponent() {
  // 路由第一次提交（`/_app` 等完 /api/me、页面块加载完）时才渲染到这里：这时 index.html 的启动画面可以撤了。
  // 绘制之前撤，不会露出一帧空白；接下来要是 AppGate 还在启动传输层，它自己画同样的启动画面（spec/web.md § 8）。
  useLayoutEffect(removeStaticBootSplash, [])
  return (
    <>
      <ThemeEffects />
      <DocumentTitle />
      <Outlet />
      <RunStopDialog />
      <ReworkDialogHost />
      <Toaster />
    </>
  )
}

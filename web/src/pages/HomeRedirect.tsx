import { useEffect } from 'react'
import { useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { useDevices } from '@/api/queries'
import { BootSplash } from '@/components/BootSplash'
import { homeTarget } from '@/features/unlock/nodes'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { Button } from '@/ui/Button'

/**
 * `/`：这个浏览器有已配对的节点 → `/inbox`（首页是「待处理」，spec/web.md § 2、§ 4.11）；没有，但账号下有节点 → `/unlock`；账号下也没有 → `/setup`，
 * 跳过过向导时去 `/inbox` 的零节点首页（spec/web.md § 2；判定在 `homeTarget`）。
 */
export function HomeRedirect() {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const order = useNodes((s) => s.order)
  const loaded = useNodes((s) => s.loaded)
  // 有已配对的节点时不需要问 hub 账号下有什么
  const needDevices = loaded && order.length === 0
  const devices = useDevices({ enabled: needDevices })
  const setupSkipped = usePrefs((s) => s.setupSkipped)
  const target = homeTarget({ nodesLoaded: loaded, localOrder: order, devices: devices.data, devicesFailed: devices.isError, setupSkipped })

  useEffect(() => {
    switch (target.to) {
      case 'inbox':
        void navigate({ to: '/inbox', replace: true })
        return
      case 'unlock':
        void navigate({ to: '/unlock', replace: true })
        return
      case 'setup':
        void navigate({ to: '/setup', replace: true })
        return
      case 'wait':
        return
    }
  }, [target.to, navigate])

  return (
    <div className="flex min-h-dvh items-center justify-center" data-testid="home-redirect" data-target={target.to}>
      {target.to === 'wait' && devices.isError ? (
        <Button onClick={() => void devices.refetch()}>{t('app.retry')}</Button>
      ) : (
        // 刚启动时这里紧接在 AppGate 的启动画面后面：用同一个画面，不在中途换成小转圈（spec/web.md § 8）
        <BootSplash />
      )}
    </div>
  )
}

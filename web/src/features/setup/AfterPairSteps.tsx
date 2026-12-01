// 刚配好一台节点之后的两问：先问要不要设节点口令，再问要不要给这个浏览器开通知（都可跳过，spec/web.md § 4.2）。
// `/setup` 向导和零节点首页共用。
import { useState } from 'react'
import { NotificationsStep } from './NotificationsStep'
import { PasswordStep } from './PasswordStep'

/** `onDone` 要稳定（`useCallback`）：通知那一问在浏览器收不了推送时会在 effect 里自己调它。 */
export function AfterPairSteps({ nodeId, onDone }: { nodeId: string; onDone: () => void }) {
  const [passwordAsked, setPasswordAsked] = useState(false)
  if (!passwordAsked) return <PasswordStep nodeId={nodeId} onDone={() => setPasswordAsked(true)} />
  return <NotificationsStep onDone={onDone} />
}

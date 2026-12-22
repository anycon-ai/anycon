// 「现在用不了这台节点」的原因和说明（spec/web.md § 6.4）。
// 节点没就绪不等于节点离线：可能是这个浏览器自己连不上 hub（那时节点在不在线无从得知），也可能还在连接。
// 只有 hub 明确说对端不在线（`peer_offline`）才能说「节点离线」。
import type { TFunction } from 'i18next'
import type { NodeConnState } from '@/transport/connection'

/** `hub`：这个浏览器和 hub 断开着；`connecting`：正在连 hub 或正在和节点建立加密通道；`node`：节点离线；`rejected`：节点不认识这个浏览器。 */
export type Unreachable = 'hub' | 'connecting' | 'node' | 'rejected'

/** 就绪时为 null。没有连接状态（不认识的节点）按节点离线处理。 */
export function unreachableReason(conn: NodeConnState | undefined): Unreachable | null {
  switch (conn) {
    case 'ready':
      return null
    case 'hub_disconnected':
      return 'hub'
    case 'hub_connecting':
    case 'hub_authed':
    case 'noise_handshaking':
      return 'connecting'
    case 'noise_failed':
      return 'rejected'
    case 'peer_offline':
    case undefined:
      return 'node'
  }
}

/** 一句说明。节点真的离线时用调用处自己的说法（`nodeKey`，它知道什么做不了），其余原因各处一样。只在节点没就绪时调用。 */
export function unreachableText(t: TFunction, conn: NodeConnState | undefined, nodeKey: string): string {
  const reason = unreachableReason(conn)
  return reason === null || reason === 'node' ? t(nodeKey) : t(`unreachable.${reason}`)
}

/** 短标签（状态行、下拉项后缀）：「未连接 hub」「连接中」「节点离线」「不被识别」。只在节点没就绪时调用。 */
export function unreachableLabel(t: TFunction, conn: NodeConnState | undefined): string {
  return t(`status.unreachable.${unreachableReason(conn) ?? 'node'}`)
}

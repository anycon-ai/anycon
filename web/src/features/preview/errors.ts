// 预览相关错误的说明（docs/protocol.md § 5.7、docs/spec/hub.md § 13.3）。
// daemon 在 `data.reason` 里给稳定的原因，hub 在错误体的 `code` 里；都按原因查专门的说法，没有再退回通用说法。
import type { TFunction } from 'i18next'
import { ApiError } from '@/api/client'
import { describeError } from '@/lib/errors'
import { managedSuffix } from '@/lib/remoteSettings'
import { useNodes } from '@/stores/nodes'
import { RpcCallError } from '@/transport/rpcClient'
import { PreviewLocalError } from './ticket'

/** `POST /api/preview/tokens` 的错误码（hub.md § 13.3）。 */
export const PREVIEW_HUB_CODES = ['preview_disabled', 'invalid_label', 'label_taken', 'too_many_labels', 'not_found'] as const

/** `forbidden` 的 `data.reason`（protocol.md § 5.7）。 */
export const PREVIEW_DAEMON_REASONS = ['port_not_allowed', 'disabled'] as const

/** `nodeId`：出错的节点；支持在 Web UI 里改设置的节点，说明里指向节点设置，旧节点指向配置文件。 */
export function describePreviewError(e: unknown, t: TFunction, nodeId?: string): string {
  if (e instanceof PreviewLocalError) return t(`preview.errors.local.${e.code}`)
  if (e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'forbidden') {
    const reason = (PREVIEW_DAEMON_REASONS as readonly string[]).find((r) => r === e.reason)
    if (reason) return t(`preview.errors.${reason}${managedSuffix(nodeId ? useNodes.getState().byId[nodeId]?.info : undefined)}`)
  }
  if (e instanceof ApiError) {
    if (e.status === 401) return t('preview.errors.unauthorized')
    const code = (PREVIEW_HUB_CODES as readonly string[]).find((c) => c === e.code)
    if (code) return t(`preview.errors.hub.${code}`)
  }
  return describeError(e, t)
}

/** 这个错误是不是「端口不在允许名单里」（`forbidden` + `port_not_allowed`）。 */
export function isPortNotAllowed(e: unknown): boolean {
  return e instanceof RpcCallError && e.kind === 'rpc' && e.code === 'forbidden' && e.reason === 'port_not_allowed'
}

/** `preview.set_port_allowed` 的错误：端口越界 / 是节点自己的端口 / 名单满了（`invalid`），名单被环境变量接管（`forbidden`）。 */
export function describeAllowPortError(e: unknown, t: TFunction): string {
  if (e instanceof RpcCallError && e.kind === 'rpc') {
    const text = t(`preview.ports.errors.${e.code}.${e.reason ?? ''}`, { defaultValue: '' })
    if (text) return text
  }
  return describeError(e, t)
}

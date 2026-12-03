// 主人确认（节点口令）的纯逻辑：daemon 拒绝放宽类改动时的 `forbidden` 原因 → 客户端要做什么。
// 哪些改动算「放宽」由 daemon 判断，这里不复制那套规则：先提交，被拒了再问口令。
import { RpcCallError } from '@/transport/rpcClient'

export type OwnerReason = 'owner_required' | 'owner_wrong_password' | 'owner_backoff' | 'owner_password_unset' | 'owner_password_untrusted'

const OWNER_REASONS: readonly string[] = ['owner_required', 'owner_wrong_password', 'owner_backoff', 'owner_password_unset', 'owner_password_untrusted']

/** daemon 拒绝一次提交的主人确认：原因，和 `owner_backoff` 时还要等多久。 */
export interface OwnerFailure {
  reason: OwnerReason
  retryAfterMs?: number
}

/** 对话框提交的结果：`done` = 这件事已经有了结论（成功，或是别的、已经另行处理的错误），对话框关掉；否则留着并显示新的原因。 */
export type OwnerOutcome = 'done' | OwnerFailure

/** 这个错误是不是主人确认没通过（`forbidden` + `owner_*`）；是就返回原因，不是返回 null。 */
export function ownerFailure(e: unknown): OwnerFailure | null {
  if (!(e instanceof RpcCallError) || e.kind !== 'rpc' || e.code !== 'forbidden') return null
  const reason = e.reason
  if (!reason || !OWNER_REASONS.includes(reason)) return null
  return { reason: reason as OwnerReason, retryAfterMs: e.retryAfterMs }
}

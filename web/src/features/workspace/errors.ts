import type { TFunction } from 'i18next'
import { describeErrorIn } from '@/lib/errors'
import { RpcCallError } from '@/transport/rpcClient'

/**
 * 移到回收站失败的说明。`busy` 有几种原因（`data.reason`：`sessions_running` / `worktree_sessions` / `flow_run`），各要用户做不同的事；
 * 旧 daemon 不带原因，用一句涵盖几种情况的说法。
 */
export function describeTrashError(e: unknown, t: TFunction): string {
  const reason = e instanceof RpcCallError && e.kind === 'rpc' ? e.reason : undefined
  return (reason && t(`project.trashErrors.${reason}`, { defaultValue: '' })) || describeErrorIn(e, t, 'project.trashErrors')
}

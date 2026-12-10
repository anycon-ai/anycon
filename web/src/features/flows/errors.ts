import type { TFunction } from 'i18next'
import { describeError } from '@/lib/errors'
import { RpcCallError } from '@/transport/rpcClient'

export function flowError(cause: unknown, t: TFunction): string {
  if (!(cause instanceof RpcCallError)) return t('errors.rpc.internal')
  if (cause.kind === 'rpc') {
    switch (cause.reason) {
      case 'run_active': return t('flows.activeRun')
      case 'budget': return t('flows.budgetUsed')
      case 'paused': return t('flows.hold.node_paused')
      case 'not_worktree_ready': return t('flows.worktreeRequired')
      case 'too_many_runs': return t('flows.tooManyRuns')
      case 'not_waiting':
      case 'not_paused':
      case 'not_running':
      case 'finished': return t('flows.stateChanged')
    }
  }
  return describeError(cause, t)
}

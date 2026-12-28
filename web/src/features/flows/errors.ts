import type { TFunction } from 'i18next'
import { describeError } from '@/lib/errors'
import { RpcCallError } from '@/transport/rpcClient'

export function flowError(cause: unknown, t: TFunction, pause?: string): string {
  if (!(cause instanceof RpcCallError)) return t('errors.rpc.internal')
  if (cause.kind === 'rpc') {
    // 放在别的节点上的 `check`（`checks.<步骤 id>`，docs/spec/daemon.md § 30.22）
    if (cause.field?.startsWith('checks.')) {
      const step = cause.field.slice('checks.'.length).replace(/[^a-z0-9_]/g, '')
      if (cause.code === 'agent_unavailable') return t('flows.checkPlace.errors.offline', { step })
      if (cause.reason === 'not_linked') return t('flows.checkPlace.errors.notLinked', { step })
      if (cause.reason === 'out_of_scope') return t('flows.checkPlace.errors.outOfScope', { step })
    }
    switch (cause.reason) {
      case 'run_active': return t('flows.activeRun')
      case 'undefined': {
        const names = cause.rpc?.data?.names
        return names?.length ? t('flows.missingChecks', { names: names.join(', ') }) : t('flows.undefined')
      }
      case 'not_configured': return t('flows.noJudge')
      case 'bad_base': return t('git.errors.bad_base')
      case 'budget': return t(pause === 'judge' || cause.field === 'judge' ? 'flows.judgeBudget' : 'flows.budgetUsed')
      case 'too_many': return t('flows.tooMany')
      case 'paused': return t('flows.hold.node_paused')
      case 'not_worktree_ready': return t('flows.worktreeRequired')
      case 'too_many_runs': return t('flows.tooManyRuns')
      case 'not_waiting':
      case 'not_paused':
      case 'not_running':
      case 'finished': return t('flows.stateChanged')
    }
  }
  if (cause.code === 'not_found') return t('flows.notFound')
  if (cause.code === 'forbidden') return t('flows.forbidden')
  if (cause.code === 'unsupported') return t('flows.issue.unsupported')
  if (cause.field === 'flow_id') return t('flows.invalidFlow')
  return describeError(cause, t)
}

export function judgeError(code: string | undefined, t: TFunction, status?: number | null) {
  switch (code) {
    case 'auth': case 'rate_limited': case 'network': case 'bad_output': case 'agent_failed':
      return t(`rules.extract.errors.${code}`)
    case 'http': return t('rules.extract.errors.http', { status: status ?? '?' })
    case 'timeout': return t('flows.judgeTimeout')
    case 'cancelled': case 'interrupted': return t('flows.judgeInterrupted')
    default: return t('flows.judgeFailed')
  }
}

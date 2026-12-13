import type { FlowAt, FlowExec, FlowLane, FlowRun } from '@/protocol'

export const samePosition = (a: FlowAt[], b: FlowAt[]) => a.length === b.length && a.every((at, i) => at.node === b[i]?.node && at.index === b[i]?.index)

export function partStatus(lane: FlowLane | undefined, merges: FlowExec[], started: FlowExec[], run?: FlowRun) {
  if (!started.length && !merges.length && (run?.status === 'done' || run?.status === 'cancelled')) return 'notStarted'
  if (lane) {
    if (lane.hold === 'capacity') return 'queued'
    return ['running', 'done', 'merging', 'conflict'].includes(lane.status) ? lane.status : 'unknown'
  }
  const merge = merges.at(-1)
  if (merge?.merge?.how) {
    switch (merge.merge.how) {
      case 'clean': case 'agent': case 'human': return 'merged'
      case 'dropped': return 'dropped'
      default: return 'unknown'
    }
  }
  if (merge) return merge.status === 'running' ? 'merging' : merge.status === 'failed' ? 'conflict' : 'unknown'
  // 无新提交时不产生合并执行。开始过而已经不在运行快照里的分支已合并。
  if (run && started.some(e => e.lane != null)) return 'merged'
  return 'queued'
}

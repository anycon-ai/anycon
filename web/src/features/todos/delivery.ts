//! 验收的是哪一次交付（spec/web.md § 4.11、§ 17.3）：普通派发的最后一轮结果，还是一次做完的流程运行。
//! 「待处理」的「待验收」段和验收页用同一个判定，结论、改动、「打开改动」和「再改改」的对象一起切换。
import { useCallback, useEffect, useRef } from 'react'
import type { TFunction } from 'i18next'
import type { FlowExec, FlowRunGetResult, TodoEvent } from '@/protocol'
import { BUILTIN_FLOW, stepLabel } from '@/features/flows/labels'
import { locate } from '@/features/flows/model/outline'
import { loadFlowRun } from '@/features/flows/service'
import { useNodes } from '@/stores/nodes'
import type { SessionItem } from '@/stores/sessions'
import { latestResult, loadHistory, loadMoreHistory, useHistoryEntry, type HistoryEntry } from './history'
import { isSessionActive, useLinkedSession } from './review'
import { putRunDetail, runDetailKey, useRunDetails, type RunDetailEntry } from './runDetails'
import type { ViewTodo } from './types'

/** 找决定性事件时，第一页之外最多再往前翻几页。 */
export const MAX_OLDER_PAGES = 5

export type Delivery = { kind: 'ordinary' } | { kind: 'flow'; runId: string } | { kind: 'pending' } | { kind: 'unknown' }

/**
 * 从新到旧（只按 `seq`，时间戳可能相同）找第一条 `result` 或做完的 `flow_finished`，它决定交付是哪一种。
 * 停掉的运行不算交付。没有运行、或节点不支持流程的项只有普通派发。
 * 有运行的项要等节点这次就绪之后第一页读成功过才判定：断线期间做完的运行不在缓存里，按缓存判定会指向更早的会话。
 */
export function selectDelivery({ hasRuns, supportsFlow, history }: { hasRuns: boolean; supportsFlow: boolean; history: Pick<HistoryEntry, 'events' | 'loaded' | 'loading' | 'hasMore' | 'failed' | 'olderPages' | 'fresh'> }): Delivery {
  if (!hasRuns || !supportsFlow) return { kind: 'ordinary' }
  if (!history.fresh) return history.failed ? { kind: 'unknown' } : { kind: 'pending' }
  const events: TodoEvent[] = [...history.events].sort((a, b) => b.seq - a.seq)
  for (const e of events) {
    if (e.kind === 'result') return { kind: 'ordinary' }
    if (e.kind === 'flow_finished' && e.outcome === 'done') return { kind: 'flow', runId: e.run_id }
  }
  if (history.failed) return { kind: 'unknown' }
  if (history.loading) return { kind: 'pending' }
  if (history.hasMore) return history.olderPages >= MAX_OLDER_PAGES ? { kind: 'unknown' } : { kind: 'pending' }
  return { kind: 'ordinary' }
}

export interface Conclusion {
  ts_ms: number
  text?: string
  truncated: boolean
  /** 只有内置模板有固定的结论行。 */
  verdict?: 'achieved' | 'remaining'
}

export interface DeliveryState {
  /** `flow`：运行详情已经读到。`error`：运行详情读失败。`unknown`：从「经过」里定不下来。 */
  status: 'ordinary' | 'flow' | 'pending' | 'unknown' | 'error'
  conclusion?: Conclusion
  /** 这次交付的会话：改动、「打开改动」和「再改改」都用它。定不下来时没有，不退回更早的普通会话。 */
  session?: SessionItem
  resolving: boolean
  /** 流程交付的会话这会儿在干活（或排队、启动中、等审批）。 */
  stepActive: boolean
  /** 流程结束之后那个会话又有过活动（含正在干活）：结论停在流程结束时。 */
  workedSince: boolean
  detail?: FlowRunGetResult
  /** 流程交付里最后一条不在车道里、有会话的执行。 */
  finalExec?: FlowExec
  canRetry: boolean
  retry: () => void
}

function fetchRunDetail(nodeId: string, runId: string): void {
  const key = runDetailKey(nodeId, runId)
  const cur = useRunDetails.getState().byKey[key]
  if (cur?.loading || cur?.detail) return
  const loading = Symbol()
  putRunDetail(key, { loading })
  const finish = (entry: RunDetailEntry): void => {
    if (useRunDetails.getState().byKey[key]?.loading === loading) putRunDetail(key, entry)
  }
  loadFlowRun(nodeId, runId).then(
    (detail) => finish({ detail }),
    (e) => {
      console.warn('anycon: could not load a flow run for review', e)
      finish({ failed: true })
    },
  )
}

function flowConclusion(detail: FlowRunGetResult, exec: FlowExec | undefined): Conclusion {
  const notes = exec?.outputs?.notes
  const verdict = exec?.outputs?.verdict
  const { run } = detail
  return {
    ts_ms: exec?.finished_ms ?? run.finished_ms ?? run.started_ms,
    text: typeof notes === 'string' ? notes : exec?.report?.text,
    truncated: typeof notes !== 'string' && exec?.report?.truncated === true,
    ...(run.flow_id === BUILTIN_FLOW && (verdict === 'achieved' || verdict === 'remaining') ? { verdict } : {}),
  }
}

/** 运行定义里这一步的名字（内置模板的步骤名按界面语言）。 */
export function execStepLabel(t: TFunction, detail: FlowRunGetResult, exec: FlowExec): string {
  const step = locate(detail.flow, exec.node)?.step
  return step ? stepLabel(t, detail.run.flow_id, step) : exec.node
}

export function useDelivery(item: ViewTodo, online: boolean): DeliveryState {
  const nodeId = item.node_id
  const history = useHistoryEntry(nodeId, item.id)
  const supportsFlow = useNodes((s) => s.byId[nodeId]?.info?.capabilities.flow === true)
  const hasRuns = (item.runs?.length ?? 0) > 0
  const delivery = selectDelivery({ hasRuns, supportsFlow, history })

  useEffect(() => {
    if (online) void loadHistory(nodeId, item.id)
  }, [online, nodeId, item.id])
  // 换直连 / 中转时 `online` 可能一直为真，靠这个重读；读失败后等用户重试或下次重连
  const outdated = hasRuns && supportsFlow && !history.fresh && !history.loading && !history.failed
  useEffect(() => {
    if (online && outdated) void loadHistory(nodeId, item.id)
  }, [online, outdated, nodeId, item.id])
  const needsOlder = delivery.kind === 'pending' && history.fresh && !history.loading && history.hasMore
  useEffect(() => {
    if (online && needsOlder) void loadMoreHistory(nodeId, item.id)
  }, [online, needsOlder, nodeId, item.id])

  const runId = delivery.kind === 'flow' ? delivery.runId : undefined
  const key = runId ? runDetailKey(nodeId, runId) : undefined
  const entry = useRunDetails((s) => (key ? s.byKey[key] : undefined))
  // 缓存有上限：读到过的详情留在组件里，被挤出去也不重读
  const kept = useRef<{ key: string; detail: FlowRunGetResult }>(undefined)
  if (key && entry?.detail) kept.current = { key, detail: entry.detail }
  const detail = key && kept.current?.key === key ? kept.current.detail : undefined
  useEffect(() => {
    if (online && runId) fetchRunDetail(nodeId, runId)
  }, [online, nodeId, runId])

  const finalExec = detail?.execs.findLast((exec) => exec.lane == null && exec.session_id)
  const ordinary = useLinkedSession(nodeId, delivery.kind === 'ordinary' ? item.sessions : undefined)
  const flow = useLinkedSession(nodeId, finalExec?.session_id ? [finalExec.session_id] : undefined)
  const linked = delivery.kind === 'ordinary' ? ordinary : flow

  const status: DeliveryState['status'] = delivery.kind === 'flow' ? (detail ? 'flow' : entry?.failed ? 'error' : 'pending') : delivery.kind
  const result = status === 'ordinary' ? latestResult(history.events) : undefined
  const conclusion = detail ? flowConclusion(detail, finalExec) : result ? { ts_ms: result.ts_ms, text: result.text, truncated: result.truncated } : undefined
  // 流程的会话不记 `result`、这一项也一直是待验收，所以靠会话摘要自己看：`updated_at_ms` 是最后一次活动的时间，和 `finished_ms` 同一个节点的时钟
  const stepSession = status === 'flow' ? linked.session : undefined
  const stepActive = !!stepSession && isSessionActive(stepSession)
  const finishedMs = detail?.run.finished_ms
  const workedSince = stepActive || (!!stepSession && finishedMs != null && stepSession.updated_at_ms > finishedMs)
  const retry = useCallback(() => {
    if (runId) fetchRunDetail(nodeId, runId)
    else void loadHistory(nodeId, item.id)
  }, [nodeId, item.id, runId])

  return {
    status,
    conclusion,
    session: linked.session,
    // 离线时什么都不会读到，不能写「正在找」
    resolving: status === 'pending' ? online : linked.resolving,
    stepActive,
    workedSince,
    detail,
    finalExec,
    canRetry: status === 'error' || (status === 'unknown' && history.failed),
    retry,
  }
}

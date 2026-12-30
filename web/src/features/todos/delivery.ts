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

/** 运行结束之后在它的某个会话里做的工作记下的结果。 */
export type FollowUpResult = Extract<TodoEvent, { kind: 'result' }>

export type Delivery = { kind: 'ordinary' } | { kind: 'flow'; runId: string; followUp?: FollowUpResult } | { kind: 'pending' } | { kind: 'unknown' }

/**
 * 从新到旧（只按 `seq`，时间戳可能相同）找第一条 `result` 或做完的 `flow_finished`，它决定交付是哪一种。
 * 带 `run_id` 的 `result` 是那次运行结束之后接着做的：交付仍是那次运行，结论换成这一条。停掉的运行不算交付。没有运行、或节点不支持流程的项只有普通派发。
 * 有运行的项要等节点这次就绪之后第一页读成功过才判定：断线期间做完的运行不在缓存里，按缓存判定会指向更早的会话。
 */
export function selectDelivery({ hasRuns, supportsFlow, history }: { hasRuns: boolean; supportsFlow: boolean; history: Pick<HistoryEntry, 'events' | 'loaded' | 'loading' | 'hasMore' | 'failed' | 'olderPages' | 'fresh'> }): Delivery {
  if (!hasRuns || !supportsFlow) return { kind: 'ordinary' }
  if (!history.fresh) return history.failed ? { kind: 'unknown' } : { kind: 'pending' }
  const events: TodoEvent[] = [...history.events].sort((a, b) => b.seq - a.seq)
  for (const e of events) {
    if (e.kind === 'result') return e.run_id ? { kind: 'flow', runId: e.run_id, followUp: e } : { kind: 'ordinary' }
    if (e.kind === 'flow_finished' && e.outcome === 'done') return { kind: 'flow', runId: e.run_id }
  }
  if (history.failed) return { kind: 'unknown' }
  if (history.loading) return { kind: 'pending' }
  if (history.hasMore) return history.olderPages >= MAX_OLDER_PAGES ? { kind: 'unknown' } : { kind: 'pending' }
  return { kind: 'ordinary' }
}

/**
 * 交付的是不是最近一次没有取消的运行（daemon 按它算 `activity`、记后续轮的 `result`，daemon.md § 30.11）。它之后的每一次都要能确认是取消了的：
 * 「经过」里有它的 `flow_finished { cancelled }`；或者结论是一条后续 `result`、而它在那之后没有新开过（节点记那条结果时它只可能是取消了的）。
 */
export function isLatestUncancelled(runs: readonly string[], runId: string, events: readonly TodoEvent[], followUp?: FollowUpResult): boolean {
  const at = runs.indexOf(runId)
  if (at < 0) return false
  return runs.slice(at + 1).every(
    (id) =>
      events.some((e) => e.kind === 'flow_finished' && e.run_id === id && e.outcome === 'cancelled') ||
      (!!followUp && !events.some((e) => e.kind === 'flow_started' && e.run_id === id && e.seq > followUp.seq)),
  )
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
  /** 从「经过」认出的运行；详情还在读时也有。 */
  runId?: string
  conclusion?: Conclusion
  /**
   * 这次交付做完的时刻（节点的时钟）：之后记下的结果、否则流程运行结束；普通派发是显示着的那条结果（最后一条 `result`）。
   * 一条 `result` 都没有、只有别的节点传回的 `remote_result` 时取其中最新的，是本节点收到结果的时刻。还没读到时没有。
   */
  finishedMs?: number
  /** 这次交付的会话：改动、「打开改动」和「再改改」都用它。定不下来时没有，不退回更早的普通会话。 */
  session?: SessionItem
  resolving: boolean
  /** 流程交付的会话这会儿在干活（或排队、启动中、等审批）。 */
  stepActive: boolean
  /** 结论之后那个会话又有过活动（含正在干活）：结论是流程结束时的，或者 `followUp` 时是之前记下的那条结果。 */
  workedSince: boolean
  /** 流程交付，但结论是运行结束之后某个会话里最近一次的结果。 */
  followUp: boolean
  /** 现在发给交付会话的话做完会记成新的结果、这一项回到处理中：节点支持（`flow_follow_up`），而且交付的是最近一次没有取消的运行。 */
  followUpRecorded: boolean
  detail?: FlowRunGetResult
  /** 流程交付里最后一条不在车道里、有会话的执行。 */
  finalExec?: FlowExec
  /** 交付会话对应的执行：平时就是 `finalExec`；结论是之后的结果时是那个会话的执行。 */
  sessionExec?: FlowExec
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

/** 别的节点传回的结果里 `seq` 最大的那条的时间。 */
function latestRemoteResultMs(events: readonly TodoEvent[]): number | undefined {
  let last: TodoEvent | undefined
  for (const e of events) if (e.kind === 'remote_result' && (!last || e.seq > last.seq)) last = e
  return last?.ts_ms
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
  const supportsFollowUp = useNodes((s) => s.byId[nodeId]?.info?.capabilities.flow_follow_up === true)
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
  const followUp = delivery.kind === 'flow' ? delivery.followUp : undefined
  const sessionExec = followUp ? detail?.execs.findLast((exec) => exec.session_id === followUp.session_id) : finalExec
  // 和普通交付一样，运行详情读到之前不给会话
  const flowSessionId = followUp ? (detail ? followUp.session_id : undefined) : (finalExec?.session_id ?? undefined)
  const ordinary = useLinkedSession(nodeId, delivery.kind === 'ordinary' ? item.sessions : undefined)
  const flow = useLinkedSession(nodeId, flowSessionId ? [flowSessionId] : undefined)
  const linked = delivery.kind === 'ordinary' ? ordinary : flow

  const status: DeliveryState['status'] = delivery.kind === 'flow' ? (detail ? 'flow' : entry?.failed ? 'error' : 'pending') : delivery.kind
  const result = status === 'ordinary' ? latestResult(history.events) : undefined
  const latest = followUp ?? result
  const conclusion = detail && !followUp ? flowConclusion(detail, finalExec) : latest && (status === 'flow' || status === 'ordinary') ? { ts_ms: latest.ts_ms, text: latest.text, truncated: latest.truncated } : undefined
  // 旧节点不记流程会话的 `result`、这一项也一直是待验收，所以靠会话摘要自己看：`updated_at_ms` 是最后一次活动的时间，和 `finished_ms` 同一个节点的时钟
  const stepSession = status === 'flow' ? linked.session : undefined
  const stepActive = !!stepSession && isSessionActive(stepSession)
  // 结论是之后记下的结果时和那条结果比：节点记 `result` 时这一轮的会话活动都已发生，正常接着做完不会晚于它。之后的工作可能
  // 没记下（节点不支持、有了更新的运行、取消或出错、报告丢了）
  const concludedMs = followUp ? followUp.ts_ms : detail?.run.finished_ms
  const workedSince = stepActive || (!!stepSession && concludedMs != null && stepSession.updated_at_ms > concludedMs)
  const retry = useCallback(() => {
    if (runId) fetchRunDetail(nodeId, runId)
    else void loadHistory(nodeId, item.id)
  }, [nodeId, item.id, runId])

  return {
    status,
    runId,
    conclusion,
    finishedMs: delivery.kind === 'flow' ? concludedMs ?? undefined : status === 'ordinary' ? result?.ts_ms ?? latestRemoteResultMs(history.events) : undefined,
    session: linked.session,
    // 离线时什么都不会读到，不能写「正在找」
    resolving: status === 'pending' ? online : linked.resolving,
    stepActive,
    workedSince,
    followUp: status === 'flow' && !!followUp,
    followUpRecorded: status === 'flow' && supportsFollowUp && !!runId && isLatestUncancelled(item.runs ?? [], runId, history.events, followUp),
    detail,
    finalExec,
    sessionExec,
    canRetry: status === 'error' || (status === 'unknown' && history.failed),
    retry,
  }
}

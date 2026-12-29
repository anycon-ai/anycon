// 流程的在线数据（docs/spec/daemon.md § 30.12）。待处理只缓存未结束的运行，执行记录按打开的界面读取。
import { forgetLibrary } from './library/store'
import { create } from 'zustand'
import { METHODS, type FlowExec, type FlowGateAnswerParams, type FlowRun, type FlowRunChanged, type FlowRunExec, type FlowRunGetResult, type FlowRunResumeParams, type FlowRunsResult, type FlowStartParams, type FlowStartResult } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { rememberQuietly, usePrefs } from '@/stores/prefs'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { applyConfirmedTodo, todoTickNow } from '@/features/todos/service'
import { noteRunCancelled } from '@/features/todos/cancelMark'

export const useFlowRuns = create<{ nodes: Record<string, Record<string, FlowRun>> }>()(() => ({ nodes: {} }))
export const supportsFlow = (nodeId: string): boolean => useNodes.getState().byId[nodeId]?.info?.capabilities.flow === true
export const lastFlowKey = (nodeId: string, project: string): string => `${nodeId}:${project}`
export const isActiveRun = (run: FlowRun): boolean => run.status === 'running' || run.status === 'paused' || run.status === 'waiting'

type RunUpdate = { run: FlowRun } | { exec: FlowExec }
const listeners = new Map<string, Set<(update: RunUpdate) => void>>()
const snapshots = new Map<string, Map<string, FlowRun>>()

export function watchFlowRun(nodeId: string, id: string, listener: (update: RunUpdate) => void): () => void {
  const key = `${nodeId}:${id}`
  const set = listeners.get(key) ?? new Set()
  listeners.set(key, set)
  set.add(listener)
  return () => {
    set.delete(listener)
    if (!set.size && listeners.get(key) === set) listeners.delete(key)
  }
}

/** 这一项没结束的那次运行。列表可能旧、多于一条，取最晚开始的。返回的是列表里的对象本身，可以直接当 selector 的结果。 */
export function latestActiveRun(runs: Record<string, FlowRun> | undefined, todoId: string): FlowRun | undefined {
  let latest: FlowRun | undefined
  for (const run of Object.values(runs ?? {})) {
    if (run.todo_id === todoId && isActiveRun(run) && (!latest || run.started_ms > latest.started_ms)) latest = run
  }
  return latest
}

export function handleFlowRunChanged(nodeId: string, notice: FlowRunChanged): void {
  const run = notice?.run
  if (!supportsFlow(nodeId) || !run?.id) return
  snapshots.get(nodeId)?.set(run.id, run)
  useFlowRuns.setState((s) => {
    const runs = s.nodes[nodeId] ?? {}
    if (isActiveRun(run)) return { nodes: { ...s.nodes, [nodeId]: { ...runs, [run.id]: run } } }
    if (!Object.hasOwn(runs, run.id)) return s
    // 只在第一次从进行中变成取消时记：之后同一次运行还可能再发通知
    if (run.status === 'cancelled') noteRunCancelled(nodeId, run.todo_id)
    const next = { ...runs }
    delete next[run.id]
    return { nodes: { ...s.nodes, [nodeId]: next } }
  })
  listeners.get(`${nodeId}:${run.id}`)?.forEach((listener) => listener({ run }))
}

export function handleFlowRunExec(nodeId: string, notice: FlowRunExec): void {
  if (!supportsFlow(nodeId) || !notice?.run_id || typeof notice.exec?.seq !== 'number') return
  listeners.get(`${nodeId}:${notice.run_id}`)?.forEach((listener) => listener({ exec: notice.exec }))
}

/** 重连时翻完所有未结束的运行，再叠上读取期间到达的通知（包括已经结束的运行）。 */
export async function syncFlowRuns(nodeId: string): Promise<void> {
  if (!supportsFlow(nodeId)) {
    forgetFlowRuns(nodeId)
    return
  }
  const changes = new Map<string, FlowRun>()
  snapshots.set(nodeId, changes)
  try {
    const runs = new Map<string, FlowRun>()
    let before: number | undefined
    for (;;) {
      const page = await rpc().request<FlowRunsResult>(nodeId, METHODS.FLOW_RUNS, { active_only: true, ...(before === undefined ? {} : { before_ms: before }) })
      if (snapshots.get(nodeId) !== changes || !supportsFlow(nodeId)) return
      for (const run of page.runs) runs.set(run.id, run)
      const next = page.runs.at(-1)?.started_ms
      if (!page.has_more || next === undefined || next === before) break
      before = next
    }
    for (const [id, run] of changes) runs.set(id, run)
    useFlowRuns.setState((s) => ({ nodes: { ...s.nodes, [nodeId]: Object.fromEntries([...runs].filter(([, run]) => isActiveRun(run))) } }))
  } finally {
    if (snapshots.get(nodeId) === changes) snapshots.delete(nodeId)
  }
}

export function forgetFlowRuns(nodeId: string): void {
  forgetLibrary(nodeId)
  snapshots.delete(nodeId)
  useFlowRuns.setState((s) => {
    if (!Object.hasOwn(s.nodes, nodeId)) return s
    const nodes = { ...s.nodes }
    delete nodes[nodeId]
    return { nodes }
  })
}

export function resetFlowRuns(): void {
  forgetLibrary()
  snapshots.clear()
  listeners.clear()
  useFlowRuns.setState({ nodes: {} })
}

/** 大纲翻完各页；答复 gate 只读包含当前执行的那一页。 */
export async function loadFlowRun(nodeId: string, id: string, gateSeq?: number, current = () => true): Promise<FlowRunGetResult> {
  const first = await rpc().request<FlowRunGetResult>(nodeId, METHODS.FLOW_RUN_GET, { id, ...(gateSeq === undefined ? {} : { after_seq: gateSeq - 1 }) })
  if (gateSeq !== undefined) return first
  const execs = [...first.execs]
  let page = first
  while (page.has_more && current()) {
    const afterSeq = page.execs.at(-1)?.seq
    if (afterSeq === undefined) break
    page = await rpc().request<FlowRunGetResult>(nodeId, METHODS.FLOW_RUN_GET, { id, after_seq: afterSeq })
    execs.push(...page.execs)
  }
  return { ...page, execs }
}

function requireFlow(nodeId: string): void {
  const conn = useNodes.getState().byId[nodeId]?.conn
  if (!supportsFlow(nodeId) || conn !== 'ready') throw new RpcCallError('offline', 'Flow node is not ready', undefined, undefined, conn)
}

async function applyRunAction(nodeId: string, id: string, send: () => Promise<FlowRun>): Promise<void> {
  requireFlow(nodeId)
  let changed = false
  const unwatch = watchFlowRun(nodeId, id, (update) => { if ('run' in update) changed = true })
  try {
    const run = await send()
    // 调度可能在回执到达前已经走到了下一个状态。
    if (!changed) handleFlowRunChanged(nodeId, { run })
  } finally {
    unwatch()
  }
}

export async function startFlow(nodeId: string, params: FlowStartParams & { run_id: string }): Promise<void> {
  const sentAt = todoTickNow()
  await applyRunAction(nodeId, params.run_id, async () => {
    const result = await rpc().request<FlowStartResult>(nodeId, METHODS.FLOW_START, params)
    await applyConfirmedTodo(nodeId, result.todo, sentAt)
    return result.run
  })
  // 节点收下了才记，放在最后
  rememberLastFlow(nodeId, params)
}

/** 按实际发出的项目记上次开的流程（这一项的项目可能是在这次派发里才选的）。 */
export function rememberLastFlow(nodeId: string, { project, flow_id }: FlowStartParams): void {
  if (project) rememberQuietly(() => usePrefs.getState().setLastFlow(lastFlowKey(nodeId, project), flow_id))
}

export const pauseFlow = (nodeId: string, id: string): Promise<void> => applyRunAction(nodeId, id, () => rpc().request<FlowRun>(nodeId, METHODS.FLOW_RUN_PAUSE, { id }))
export const cancelFlow = (nodeId: string, id: string): Promise<void> => applyRunAction(nodeId, id, () => rpc().request<FlowRun>(nodeId, METHODS.FLOW_RUN_CANCEL, { id }))
export const resumeFlow = (nodeId: string, params: FlowRunResumeParams): Promise<void> => applyRunAction(nodeId, params.id, () => rpc().request<FlowRun>(nodeId, METHODS.FLOW_RUN_RESUME, params))
export const answerFlowGate = (nodeId: string, params: FlowGateAnswerParams): Promise<void> => applyRunAction(nodeId, params.run_id, () => rpc().request<FlowRun>(nodeId, METHODS.FLOW_GATE_ANSWER, params))

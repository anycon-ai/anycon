// 所有写操作在线执行；通知合并成一次重读。序号防止旧请求盖掉新快照，清理后在途请求失效。
import type { TwinAnswerParams, TwinDeleteRunsResult, TwinGetResult, TwinQuestion, TwinQuestionNotice, TwinQuestionsResult, TwinRun, TwinRunsResult, TwinSetParams, TwinDryRunResult, TwinStatsResult } from '@/protocol'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { useNodes } from '@/stores/nodes'
import { emptyTwin, supportsTwin, supportsTwinStats, useTwin } from './store'

const versions = new Map<string, number>()
const nextVersion = (id: string): number => {
  const v = (versions.get(id) ?? 0) + 1
  versions.set(id, v)
  return v
}
const lifetimes = new Map<string, number>()
const lifetime = (id: string): number => lifetimes.get(id) ?? 0
function checkLifetime(id: string, started: number): void {
  if (lifetime(id) !== started) throw new RpcCallError('offline', 'Twin node was forgotten')
}
/** Twin 页上挂着的卡片数（按节点）。只有有人要看统计时才读 `twin.stats`；侧栏状态条、待办页只要状态。 */
const statsWanted = new Map<string, number>()
export function wantTwinStats(id: string): () => void {
  statsWanted.set(id, (statsWanted.get(id) ?? 0) + 1)
  let released = false
  return () => {
    if (released) return
    released = true
    const left = (statsWanted.get(id) ?? 1) - 1
    if (left > 0) statsWanted.set(id, left)
    else statsWanted.delete(id)
  }
}
const pending = new Map<string, Promise<void>>()
/** 运行期间又有人要求重读：带闸门的调用把闸门留在这里，重读也要等它们放行才落地。 */
const dirty = new Map<string, Array<Promise<boolean>>>()
/**
 * `gate`：`syncNode` 在新的 `node.info` 检查完之前不放行结果（版本不兼容 / 节点不再支持 Twin 时 resolve 成 false），这一轮作废就什么都不落地。
 */
export async function syncTwin(id: string, gate?: Promise<boolean>): Promise<void> {
  if (!supportsTwin(id) || useNodes.getState().byId[id]?.conn !== 'ready') return
  const running = pending.get(id)
  if (running) {
    dirty.set(id, [...(dirty.get(id) ?? []), ...(gate ? [gate] : [])])
    await running
    if (gate) await gate // 自己的这一轮检查完之前不算同步完
    return
  }
  const version = nextVersion(id)
  const task = (async () => {
    try {
      // 统计失败不拖累其余数据：记在 `statsFailed` 上，趋势区显示错误和重试，下次重读成功就清掉
      const days = useTwin.getState().nodes[id]?.statsDays ?? 7
      const wantStats = supportsTwinStats(id) && statsWanted.has(id)
      let statsFailed = false
      const [value, runs, questions, stats] = await Promise.all([
        rpc().request<TwinGetResult>(id, 'twin.get', {}),
        rpc().request<TwinRunsResult>(id, 'twin.runs', { limit: 50 }),
        rpc().request<TwinQuestionsResult>(id, 'twin.questions', {}),
        wantStats
          ? rpc().request<TwinStatsResult>(id, 'twin.stats', { days }).catch(() => {
              statsFailed = true
              return undefined
            })
          : Promise.resolve(undefined),
      ])
      if (gate && !(await gate)) return
      if (versions.get(id) === version && supportsTwin(id)) {
        useTwin.getState().patch(id, { value, runs: runs.runs, questions: questions.questions, failed: false, ...(stats ? { stats: stats.days, statsFailed: false } : {}), ...(statsFailed ? { statsFailed: true } : {}) })
      }
    } catch {
      if (gate && !(await gate)) return
      if (versions.get(id) === version) useTwin.getState().patch(id, { failed: true })
    }
  })()
  pending.set(id, task)
  await task
  if (pending.get(id) === task) {
    pending.delete(id)
    const gates = dirty.get(id)
    if (dirty.delete(id)) await syncTwin(id, gates && gates.length > 0 ? Promise.all(gates).then((ok) => ok.every(Boolean)) : undefined)
  }
}
function requireOnline(id: string): void {
  const conn = useNodes.getState().byId[id]?.conn
  if (!supportsTwin(id) || conn !== 'ready') throw new RpcCallError('offline', 'Twin node is not ready', undefined, undefined, conn)
}
export async function setTwin(id: string, params: TwinSetParams): Promise<void> {
  requireOnline(id)
  const started = lifetime(id)
  nextVersion(id)
  const value = await rpc().request<TwinGetResult>(id, 'twin.set', params)
  checkLifetime(id, started)
  if (supportsTwin(id)) useTwin.getState().patch(id, { value, failed: false })
  await syncTwin(id)
}
export async function dryRunTwin(id: string): Promise<TwinDryRunResult> {
  requireOnline(id)
  const started = lifetime(id)
  const result = await rpc().request<TwinDryRunResult>(id, 'twin.dry_run', {}, 16 * 60_000)
  checkLifetime(id, started)
  await syncTwin(id)
  return result
}
/**
 * 删除 `[fromMs, toMs)` 里开始的运行记录（运行记录按天删除）。节点不删还在进行的那一次；本地快照先去掉已结束的，
 * 不等重读，再重读一次让统计跟上。返回节点删了几条。
 */
export async function deleteTwinRuns(id: string, fromMs: number, toMs: number): Promise<number> {
  requireOnline(id)
  const started = lifetime(id)
  const result = await rpc().request<TwinDeleteRunsResult>(id, 'twin.delete_runs', { from_ms: fromMs, to_ms: toMs })
  checkLifetime(id, started)
  const cur = useTwin.getState().nodes[id]
  if (cur) {
    nextVersion(id)
    useTwin.getState().patch(id, { runs: cur.runs.filter((r) => !inDeletedRange(r, fromMs, toMs)) })
  }
  await syncTwin(id)
  return result.deleted
}
/** 这条运行会不会被 `twin.delete_runs { from_ms, to_ms }` 删掉：在范围里开始、已经结束。 */
export const inDeletedRange = (r: TwinRun, fromMs: number, toMs: number): boolean =>
  r.started_ms >= fromMs && r.started_ms < toMs && r.finished_ms != null
/** 切换趋势区间并按新区间重读；已有的旧区间数据先留着，读到之前不清空。 */
export async function setTwinStatsRange(id: string, days: number): Promise<void> {
  useTwin.getState().patch(id, { statsDays: days, statsFailed: false })
  await syncTwin(id)
}
/** 趋势区的「重试」：先回到读取中，再重读一次。 */
export async function retryTwinStats(id: string): Promise<void> {
  useTwin.getState().patch(id, { statsFailed: false })
  await syncTwin(id)
}
export async function wakeTwin(id: string): Promise<void> {
  requireOnline(id)
  const started = lifetime(id)
  await rpc().request(id, 'twin.wake', {})
  checkLifetime(id, started)
  await syncTwin(id)
}
export async function answerTwin(id: string, params: TwinAnswerParams): Promise<void> {
  requireOnline(id)
  const started = lifetime(id)
  const question = await rpc().request<TwinQuestion>(id, 'twin.answer', params)
  checkLifetime(id, started)
  handleTwinQuestion(id, { question })
  await syncTwin(id)
}
export function handleTwinQuestion(id: string, notice: TwinQuestionNotice): void {
  if (!supportsTwin(id) || !notice?.question?.id) return
  const cur = useTwin.getState().nodes[id] ?? emptyTwin()
  const q = notice.question
  const old = cur.questions.find((x) => x.id === q.id)
  if (old && old.status !== 'open' && q.status === 'open') return
  nextVersion(id)
  useTwin.getState().patch(id, { questions: [...cur.questions.filter((x) => x.id !== q.id), q] })
}
export function forgetTwin(id: string): void {
  lifetimes.set(id, lifetime(id) + 1)
  nextVersion(id)
  dirty.delete(id)
  pending.delete(id)
  useTwin.getState().remove(id)
}
export function resetTwin(): void {
  for (const id of new Set([...versions.keys(), ...Object.keys(useTwin.getState().nodes)])) forgetTwin(id)
}

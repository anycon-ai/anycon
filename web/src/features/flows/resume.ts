// 清单项「处理中」但其实什么都没在跑的情况：它没结束的流程运行停在一个到点会自己恢复的暂停上。`activity` 仍是 daemon 算的
// `working`（docs/spec/daemon.md § 30.11），写「agent 在处理」的地方改写恢复时刻和原因（docs/spec/web.md § 4.12）。
import type { TFunction } from 'i18next'
import type { FlowPause, FlowRun } from '@/protocol'
import { isWorking } from '@/features/session/group'
import { formatDateTime, formatShortDateTime } from '@/lib/format'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { autoResumeAt, pauseText } from './labels'
import { latestActiveRun, useFlowRuns } from './service'

export interface ResumeNotice {
  /** 格式化好的恢复时刻。 */
  time: string
  /** 「将于 … 自动恢复」。 */
  when: string
  /** 暂停原因。 */
  reason: string
  /** 列表的窄行上写的短句：原因在前，时间缩短（`shortResumeText`）。 */
  short: string
  dispatches: { used: number; limit: number }
}

/**
 * 「用量限额 · 16:00 自动恢复」：列表行只有一行、手机上会截断，原因放最前面，日期只在不是今天时写。
 * `pause` 要是到点会自己恢复的那几种（`autoResumeAt` 有值）。
 */
export function shortResumeText(t: TFunction, pause: Pick<FlowPause, 'reason'>, at: number, lang: string): string {
  return t('flows.resumeShort.text', { reason: t(`flows.resumeShort.${pause.reason}`), time: formatShortDateTime(at, lang) })
}

/**
 * 浏览器知道这一项没结束的运行停在自己会恢复的暂停上时，给出要写的话。派发的会话或这次运行的会话（暂停期间别的车道照常跑）
 * 还在干活时不给：那时「agent 在处理」是对的。浏览器手里没有运行摘要（还没读到、节点离线后被清掉）时也不给。
 */
export function useResumeNotice(item: { node_id: string; id: string; sessions?: readonly string[] | null }, t: TFunction, lang: string): ResumeNotice | undefined {
  const supported = useNodes((s) => s.byId[item.node_id]?.info?.capabilities.flow === true)
  const run: FlowRun | undefined = useFlowRuns((s) => latestActiveRun(s.nodes[item.node_id], item.id))
  const busy = useSessions((s) =>
    Object.values(s.list).some((session) => session.node_id === item.node_id && (item.sessions?.includes(session.id) || (!!run && session.flow_run?.run_id === run.id)) && isWorking(session)),
  )
  const at = run && autoResumeAt(run)
  if (!supported || busy || !run?.pause || at === undefined) return undefined
  const format = (ms: number): string => formatDateTime(ms, lang)
  const time = format(at)
  return { time, when: t('flows.autoResume', { time }), reason: pauseText(t, run.pause, format, { roles: run.roles, checks: run.checks }).label, short: shortResumeText(t, run.pause, at, lang), dispatches: { used: run.dispatches, limit: run.limits.max_dispatches } }
}

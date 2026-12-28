//! 已结束的流程运行的详情缓存（按 `node:run`），验收用。运行结束后记录不再变，同一份给「待处理」的行、详情和验收页共用。
//! 只在内存里（结论是 agent 写的文字，按会话内容对待）。读取在 `delivery.ts`，这里不依赖别的模块，清单的清理可以直接调用。
import { create } from 'zustand'
import type { FlowRunGetResult } from '@/protocol'

export interface RunDetailEntry {
  detail?: FlowRunGetResult
  failed?: boolean
  /** 正在读：同一个运行只发一轮请求；读完时它已经被清掉（节点移除、重置）就不写回。 */
  loading?: symbol
}

const LIMIT = 200

export const useRunDetails = create<{ byKey: Record<string, RunDetailEntry> }>()(() => ({ byKey: {} }))

export const runDetailKey = (nodeId: string, runId: string): string => `${nodeId}:${runId}`

/** 写一条；超过上限丢最早写入的（正在读的和刚写的这一条不丢）。 */
export function putRunDetail(key: string, entry: RunDetailEntry): void {
  useRunDetails.setState((s) => {
    const byKey = { ...s.byKey, [key]: entry }
    const keys = Object.keys(byKey)
    for (const old of keys.filter((k) => k !== key && !byKey[k]!.loading).slice(0, Math.max(0, keys.length - LIMIT))) delete byKey[old]
    return { byKey }
  })
}

export function dropRunDetails(nodeId: string): void {
  const prefix = `${nodeId}:`
  useRunDetails.setState((s) => ({ byKey: Object.fromEntries(Object.entries(s.byKey).filter(([k]) => !k.startsWith(prefix))) }))
}

export const resetRunDetails = (): void => useRunDetails.setState({ byKey: {} })

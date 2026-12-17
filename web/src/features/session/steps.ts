// 连续步骤的分组（docs/spec/web.md § 4.6「连续步骤」，web/DESIGN.md「工具行」）。
// 一段 = 同一轮里连续的思考行和工具行，中间没有 agent 的文字、卡片或提示。只管「哪些行收进哪一组」，不管怎么画。
import type { ToolCategory } from '@/protocol'

/** 一行步骤的类别：工具的 category，或思考。 */
export type StepKind = ToolCategory | 'thinking'

export interface StepInfo {
  kind: StepKind
  failed: boolean
  /** 还在跑（含后台运行中）。 */
  running: boolean
}

/** 一段至少这么多行才收成一行摘要；3 行以内不收。 */
export const GROUP_MIN = 4
/** 正在进行的那一段只露出最近这么多行。 */
export const LIVE_KEEP = 3

export type StepPlan =
  /** 不收的行（不是步骤，或者所在的段不够长、或者设置成了「全部显示」）。 */
  | { type: 'row'; index: number }
  /** 一段收成一行摘要，展开是原来的这些行。 */
  | { type: 'summary'; indices: number[] }
  /** 正在进行的那一段：`hidden` 收在「前面还有 N 步」后面，`shown` 照常显示（最近 3 行，加上在跑的、失败的）。 */
  | { type: 'live'; hidden: number[]; shown: number[] }

/**
 * `steps[i]`：第 i 行是步骤就是它的信息，否则 `undefined`（它把前后隔成两段）。
 * `liveTail`：最后一段一直排到列表末尾、并且这一轮还在进行，它就是「正在进行的那一段」。
 * `all`：外观设置里的「工具步骤：全部显示」，一律不分组。
 */
export function planSteps(steps: ReadonlyArray<StepInfo | undefined>, opts: { liveTail: boolean; all: boolean }): StepPlan[] {
  const plan: StepPlan[] = []
  let i = 0
  while (i < steps.length) {
    if (!steps[i] || opts.all) {
      plan.push({ type: 'row', index: i })
      i++
      continue
    }
    let end = i
    while (end < steps.length && steps[end]) end++
    const indices = Array.from({ length: end - i }, (_, k) => i + k)
    if (opts.liveTail && end === steps.length) {
      // 在跑的、失败的不收；最近 3 行不收
      const keep = (idx: number): boolean => idx >= end - LIVE_KEEP || !!steps[idx]!.running || !!steps[idx]!.failed
      const hidden = indices.filter((idx) => !keep(idx))
      if (hidden.length > 0) plan.push({ type: 'live', hidden, shown: indices.filter(keep) })
      else for (const idx of indices) plan.push({ type: 'row', index: idx })
    } else if (indices.length >= GROUP_MIN) {
      plan.push({ type: 'summary', indices })
    } else {
      for (const idx of indices) plan.push({ type: 'row', index: idx })
    }
    i = end
  }
  return plan
}

/** 摘要里的一类：显示名的 key 后缀和次数。`mcp` 和 `other` 合在一起。 */
export type SummaryKind = 'run' | 'read' | 'edit' | 'search' | 'open' | 'subagent' | 'other' | 'thinking'

const SUMMARY_KIND: Record<StepKind, SummaryKind> = {
  shell: 'run',
  file_read: 'read',
  file_edit: 'edit',
  search: 'search',
  web: 'open',
  subagent: 'subagent',
  mcp: 'other',
  other: 'other',
  thinking: 'thinking',
}

export interface StepSummary {
  total: number
  /** 出现过的类别，次数多的在前（一样多的按先出现的）。 */
  parts: { kind: SummaryKind; count: number }[]
  failed: number
  running: boolean
}

export function summarizeSteps(steps: readonly StepInfo[]): StepSummary {
  const counts = new Map<SummaryKind, number>()
  for (const s of steps) counts.set(SUMMARY_KIND[s.kind], (counts.get(SUMMARY_KIND[s.kind]) ?? 0) + 1)
  // Map 按插入顺序遍历，sort 是稳定的：一样多的保持先出现的在前
  const parts = [...counts].map(([kind, count]) => ({ kind, count })).sort((a, b) => b.count - a.count)
  return { total: steps.length, parts, failed: steps.filter((s) => s.failed).length, running: steps.some((s) => s.running) }
}

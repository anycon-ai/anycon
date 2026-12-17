// 已允许的工具审批并进它批准的那次调用（docs/spec/web.md § 4.6「审批记录」）。
// 协议里的权限请求不带工具调用的 id，所以在 Web UI 里按「同一轮、同一类、参数逐项相等」配对；配不上的审批照旧单独一行。
import type { Block, PermissionBlock, ToolBlock } from './reducer'

/** 已经答复、选的是允许类选项的工具审批：只有这种才并进调用。拒绝的、问答、计划、切模式的照旧单独一行。 */
export function isMergeableApproval(b: PermissionBlock): boolean {
  if (b.kind !== 'tool' || !b.resolved || !b.detail.tool) return false
  const opt = b.options.find((o) => o.id === b.resolved?.optionId)
  // daemon 自己答复、又没有对应选项的（超时、取消）算不上「允许」
  return !!opt && opt.kind.startsWith('allow')
}

/** 结构相等：对象按键逐项比（键的顺序无关），数组按位置比。 */
export function sameValue(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false
  if (Array.isArray(a) !== Array.isArray(b)) return false
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((v, i) => sameValue(v, b[i]))
  const ka = Object.keys(a)
  const kb = Object.keys(b)
  const rb = b as Record<string, unknown>
  return ka.length === kb.length && ka.every((k) => Object.hasOwn(rb, k) && sameValue((a as Record<string, unknown>)[k], rb[k]))
}

function matches(p: PermissionBlock, t: ToolBlock): boolean {
  const tool = p.detail.tool
  return !!tool && tool.category === t.category && sameValue(tool.input ?? null, t.input ?? null)
}

/**
 * 审批块的 key → 它批准的那次调用的 key。只在同一轮里找（用户消息、`turn_start`、`turn_done` 是轮的边界），
 * 子 agent 内部的调用不参与（收起的子 agent 里看不到，审批就该留在外面）。每次调用最多配一个审批。
 *
 * 顺序：各家 adapter 先发 `tool_call` 再问（Claude Code 的 `assistant` 消息先于 `can_use_tool`，ACP / Codex 也先宣布调用），
 * mock agent 则先问再发。所以先找审批**之前**最近的一个还没配上的调用，没有再找**之后**第一个。
 */
export function pairApprovals(blocks: readonly Block[]): Map<string, string> {
  const pairs = new Map<string, string>()
  const taken = new Set<string>()
  let turn: { tools: ToolBlock[]; approvals: { block: PermissionBlock; at: number }[] } = { tools: [], approvals: [] }
  const flush = (): void => {
    for (const { block, at } of turn.approvals) {
      const before = turn.tools.slice(0, at).findLast((t) => !taken.has(t.key) && matches(block, t))
      const hit = before ?? turn.tools.slice(at).find((t) => !taken.has(t.key) && matches(block, t))
      if (!hit) continue
      taken.add(hit.key)
      pairs.set(block.key, hit.key)
    }
    turn = { tools: [], approvals: [] }
  }
  for (const b of blocks) {
    if (b.type === 'user' || b.type === 'turn_start' || b.type === 'turn_done') flush()
    else if (b.type === 'tool' && !b.parentId) turn.tools.push(b)
    else if (b.type === 'permission' && isMergeableApproval(b)) turn.approvals.push({ block: b, at: turn.tools.length })
  }
  flush()
  return pairs
}

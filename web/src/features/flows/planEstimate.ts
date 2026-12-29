/**
 * 内置模板「批准计划」那个 gate 前的派发次数估算（docs/spec/web.md § 17.2）。只做纯计算。
 */
import type { Flow, FlowGateWait, FlowNode, FlowRun } from '@/protocol'
import { BUILTIN_FLOW } from './labels'

/** 内置模板每个条目最多跑几轮「实现 → 审查」、最多几个条目。快照里和这里不一样时不估算。 */
const ROUNDS = 3
const MAX_ITEMS = 12

/** 估算里会派发 agent 的三个角色名，从快照里取。 */
export interface PlanRoles {
  /** 收尾步骤（整体审查）的角色。 */
  final: string
  build: string
  review: string
}

/** `node` 是不带重试的 agent 步骤时返回它的角色。 */
function plainAgent(node: FlowNode | undefined, id?: string): string | undefined {
  return node?.kind === 'agent' && (id === undefined || node.id === id) && !node.retries ? node.role : undefined
}

/**
 * 快照和这里认得的形状完全一致时返回角色：`plan` → `approve`（审 `plan.steps`）→ 紧接着逐项过 `approve.approved`
 * （不并行、没有 `resolve`、最多 12 项）→ 一个收尾的 agent 步骤；逐项里只有一个最多三轮的循环，体是 `build`、`review`
 * 两个步骤，都不重试。派发次数只对这个形状成立。
 */
function knownShape(flow: Flow): PlanRoles | undefined {
  const [plan, gate, map, wrap, ...rest] = flow.body
  if (rest.length || plan?.kind !== 'agent' || plan.id !== 'plan') return undefined
  if (gate?.kind !== 'gate' || gate.id !== 'approve' || gate.form !== 'review' || gate.of?.step !== 'plan' || gate.of.field !== 'steps') return undefined
  if (map?.kind !== 'map' || map.over.step !== 'approve' || map.over.field !== 'approved') return undefined
  if ((map.parallel ?? 1) !== 1 || map.resolve || map.max !== MAX_ITEMS || map.body.length !== 1) return undefined
  const loop = map.body[0]
  if (loop?.kind !== 'loop' || loop.max !== ROUNDS || loop.body.length !== 2) return undefined
  const build = plainAgent(loop.body[0], 'build')
  const review = plainAgent(loop.body[1], 'review')
  const final = plainAgent(wrap)
  return build && review && final ? { final, build, review } : undefined
}

/** 这个 gate 要显示估算时返回角色。快照没读到、或者不是认得的形状时是 `undefined`。 */
export function planRoles(run: FlowRun, gate: FlowGateWait, flow: Flow | undefined): PlanRoles | undefined {
  if (run.flow_id !== BUILTIN_FLOW || gate.node !== 'approve' || gate.form !== 'review' || !flow) return undefined
  return knownShape(flow)
}

export interface DispatchRange {
  min: number
  max: number
}

/** 批准 `items` 个条目之后正常路径上还要派发几次：每条 1 到 3 轮、每轮 2 次，最后整体审查 1 次。 */
export function dispatchRange(items: number): DispatchRange {
  return { min: 2 * items + 1, max: 2 * ROUNDS * items + 1 }
}

/** 批准之后每个角色要派发几次，和 [`dispatchRange`] 同一条正常路径；不再派发的角色不列。 */
export function roleShares(roles: PlanRoles, items: number): Map<string, DispatchRange> {
  const shares = new Map<string, DispatchRange>()
  const add = (role: string, min: number, max: number) => {
    const before = shares.get(role)
    shares.set(role, { min: min + (before?.min ?? 0), max: max + (before?.max ?? 0) })
  }
  add(roles.final, 1, 1)
  if (items > 0) for (const role of [roles.build, roles.review]) add(role, items, ROUNDS * items)
  return shares
}

/** `short`：每一步都一次通过也不够；`maybe`：有步骤要多跑几轮时不够。 */
export type LimitLevel = 'short' | 'maybe'

/** 剩几次。任何一个数读不到就是 `undefined`，不猜。 */
export function remaining(limit: number | undefined, used: number | undefined): number | undefined {
  return Number.isFinite(limit) && Number.isFinite(used) ? Math.max(0, limit! - used!) : undefined
}

export function limitLevel(range: DispatchRange | undefined, left: number | undefined): LimitLevel | undefined {
  if (!range || left === undefined) return undefined
  if (range.min > left) return 'short'
  return range.max > left ? 'maybe' : undefined
}

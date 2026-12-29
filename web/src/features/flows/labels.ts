import type { TFunction } from 'i18next'
import type { AgentInfo, Flow, FlowNode, FlowPause, FlowPauseReason, FlowRun, MirrorLink } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { autoModeUnavailable } from '@/features/mirror/agent'
import { locate } from './model/outline'
import { checkNodeName } from './remoteChecks'
import { isKnownFlowReason } from '@/features/todos/flowReasons'

export const flowRunAnchor = (id: string): string => `flow-run-${id}`

export const BUILTIN_FLOW = 'builtin:plan-build-review'

const builtinSteps = new Set(['plan', 'approve', 'each', 'work', 'build', 'review', 'wrap'])
// 内置模板的角色按它的步骤先后排：规划、实现、审查。
const builtinRoleOrder = ['planner', 'coder', 'reviewer']
const builtinRoles = new Set(builtinRoleOrder)

export function flowName(t: TFunction, id: string, name: string): string {
  return id === BUILTIN_FLOW ? t('flows.builtin.name') : cleanHintText(name, 80) || id
}

export function roleLabel(t: TFunction, flowId: string | null | undefined, name: string, label?: string | null): string {
  return flowId === BUILTIN_FLOW && builtinRoles.has(name) ? t(`flows.builtin.roles.${name}`) : cleanHintText(label) || name
}

/**
 * 列表里一份流程的各角色名。协议里的 `roles` 是按标识符排序的映射，定义里没有别的顺序可循；
 * 内置模板的角色是已知的，按它的步骤先后排，和模板的名字对得上。
 */
export function roleLabels(t: TFunction, flowId: string, roles: Record<string, { label?: string | null }>): string[] {
  const keys = Object.keys(roles)
  if (flowId === BUILTIN_FLOW) {
    const rank = (key: string) => builtinRoleOrder.includes(key) ? builtinRoleOrder.indexOf(key) : builtinRoleOrder.length
    keys.sort((a, b) => rank(a) - rank(b))
  }
  return keys.map(key => roleLabel(t, flowId, key, roles[key]?.label))
}

export function stepLabel(t: TFunction, flowId: string | null | undefined, node: FlowNode): string {
  switch (node.kind) {
    case 'agent': case 'check': case 'judge': case 'choice': case 'parallel':
    case 'gate':
    case 'loop':
    case 'map':
      return flowId === BUILTIN_FLOW && builtinSteps.has(node.id) ? t(`flows.builtin.steps.${node.id}`) : cleanHintText(node.title, 80) || node.id
    default:
      return t('flows.unknownStep')
  }
}

export function pauseLabel(t: TFunction, reason: FlowPauseReason): string {
  if (reason === 'user') return t('flows.pausedByUser')
  return isKnownFlowReason(reason) ? t(`todos.history.flow.reason.${reason}`) : t('flows.unknownStatus')
}

function isInvalidSettingsPause(pause: FlowPause): boolean {
  return pause.reason === 'error' && pause.detail === 'invalid_settings'
}

/** daemon 到点自己恢复这次暂停的时刻（和 daemon 的 `auto_resume_at` 同一个判断）；别的暂停、别的状态没有。 */
export function autoResumeAt(run: Pick<FlowRun, 'status' | 'pause'>): number | undefined {
  const pause = run.status === 'paused' ? run.pause : undefined
  if (!pause || (pause.reason !== 'usage_limit' && pause.reason !== 'agent_unavailable' && pause.reason !== 'node_unavailable')) return undefined
  return pause.resume_at_ms ?? undefined
}

export function pauseNeedsAgent(pause: FlowPause, roles: FlowRun['roles'] | undefined): boolean {
  return pause.reason === 'agent_unavailable' || (isInvalidSettingsPause(pause) && !!pause.node && !!roles &&
    Object.values(roles).some((role) => role.mode === 'auto' && role.agent.includes('@')))
}

/** `label` 是暂停原因的短语（也嵌进「流程停下来了：…」），`hint` 是额外的说明。 */
export function pauseText(t: TFunction, pause: FlowPause, formatTime: (ms: number) => string, context?: {
  flow?: Flow
  roles: FlowRun['roles']
  agents?: readonly AgentInfo[]
  /** 放在别的节点上的 `check` 和这台节点的镜像连接：`node_unavailable` 用它们写节点名。 */
  checks?: FlowRun['checks']
  links?: readonly MirrorLink[]
}): { label: string; hint?: string } {
  const label = pauseLabel(t, pause.reason)
  if (pause.reason === 'node_unavailable') return nodeUnavailableText(t, pause, formatTime, label, context)
  if (!pauseNeedsAgent(pause, context?.roles)) return { label }

  const step = pause.node && context?.flow ? locate(context.flow, pause.node)?.step : undefined
  const role = step?.kind === 'agent' ? context?.roles[step.role] : undefined
  const agent = role ? context?.agents?.find((info) => info.id === role.agent) : undefined
  const name = cleanHintText(agent?.host?.name, 80)
  if (isInvalidSettingsPause(pause)) {
    if (!role?.agent.includes('@') || !autoModeUnavailable(agent, role.mode)) return { label }
    const hint = name ? t('flows.autoModeUnavailable.named', { name }) : t('flows.autoModeUnavailable.anonymous')
    return { label, hint }
  }

  const who = name ? { name } : {}
  const anon = name ? '' : 'Anon'
  if (pause.detail === 'refused') {
    const label = t(`flows.agentUnavailable.reason.refused${anon}`, who)
    if (pause.resume_at_ms != null) return { label, hint: t(`flows.agentUnavailable.hint.refusedAt${anon}`, { ...who, time: formatTime(pause.resume_at_ms) }) }
    return { label, hint: t(`flows.agentUnavailable.hint.refused${anon}`, who) }
  }
  // 只有 `not_ready`、`offline` 是「在等那边的 agent」；缺省或不认识的 detail 只写原因，不许诺什么
  if (pause.detail !== 'not_ready' && pause.detail !== 'offline') return { label }
  return { label: t(`flows.agentUnavailable.reason.waiting${anon}`, who), hint: t(`flows.agentUnavailable.hint.waiting${anon}`, who) }
}

function nodeUnavailableText(t: TFunction, pause: FlowPause, formatTime: (ms: number) => string, fallback: string, context?: {
  checks?: FlowRun['checks']
  links?: readonly MirrorLink[]
}): { label: string; hint?: string } {
  const target = pause.node ? context?.checks?.[pause.node] : undefined
  const name = target ? checkNodeName(context?.links ?? [], target.node) : ''
  const who = name ? { name } : {}
  const anon = name ? '' : 'Anon'
  if (pause.detail === 'offline') {
    return { label: t(`flows.nodeUnavailable.reason.offline${anon}`, who), hint: t(`flows.nodeUnavailable.hint.offline${anon}`, who) }
  }
  if (pause.detail !== 'refused') return { label: fallback }
  const label = t(`flows.nodeUnavailable.reason.refused${anon}`, who)
  if (pause.resume_at_ms != null) return { label, hint: t(`flows.nodeUnavailable.hint.refusedAt${anon}`, { ...who, time: formatTime(pause.resume_at_ms) }) }
  return { label, hint: t(`flows.nodeUnavailable.hint.refused${anon}`, who) }
}

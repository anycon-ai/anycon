import type { TFunction } from 'i18next'
import type { AgentInfo, Flow, FlowNode, FlowPause, FlowPauseReason, FlowRun } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { isKnownFlowReason } from '@/features/todos/flowReasons'

export const flowRunAnchor = (id: string): string => `flow-run-${id}`

export const BUILTIN_FLOW = 'builtin:plan-build-review'

const builtinSteps = new Set(['plan', 'approve', 'each', 'work', 'build', 'review', 'wrap'])
const builtinRoles = new Set(['planner', 'coder', 'reviewer'])

export function flowName(t: TFunction, id: string, name: string): string {
  return id === BUILTIN_FLOW ? t('flows.builtin.name') : cleanHintText(name) || id
}

export function roleLabel(t: TFunction, flowId: string | null | undefined, name: string, label?: string | null): string {
  return flowId === BUILTIN_FLOW && builtinRoles.has(name) ? t(`flows.builtin.roles.${name}`) : cleanHintText(label) || name
}

export function stepLabel(t: TFunction, flowId: string | null | undefined, node: FlowNode): string {
  switch (node.kind) {
    case 'agent':
    case 'gate':
    case 'loop':
    case 'map':
      return flowId === BUILTIN_FLOW && builtinSteps.has(node.id) ? t(`flows.builtin.steps.${node.id}`) : cleanHintText(node.title) || node.id
    default:
      return t('flows.unknownStep')
  }
}

export function pauseLabel(t: TFunction, reason: FlowPauseReason): string {
  if (reason === 'user') return t('flows.pausedByUser')
  return isKnownFlowReason(reason) ? t(`todos.history.flow.reason.${reason}`) : t('flows.unknownStatus')
}

function stepRole(body: readonly FlowNode[], step: string): string | undefined {
  for (const node of body) {
    if (node.kind === 'agent' && node.id === step) return node.role
    if (node.kind === 'loop' || node.kind === 'map') {
      const found = stepRole(node.body, step)
      if (found) return found
    }
  }
  return undefined
}

/** 暂停的那一步用的 agent 所在的节点名：步骤的角色 → 开始时解析好的 agent → 列表里的 `host.name`。取不到返回 `undefined`。 */
export function pauseNodeName(run: FlowRun, flow: Flow | undefined, agents: readonly AgentInfo[] | undefined): string | undefined {
  const step = run.pause?.node
  const role = step && flow ? stepRole(flow.body, step) : undefined
  const agentId = role ? run.roles[role]?.agent : undefined
  const host = agentId ? agents?.find((agent) => agent.id === agentId)?.host : undefined
  return cleanHintText(host?.name, 80) || undefined
}

/**
 * 暂停的文字。`label` 是和别的暂停原因一样的小写短语（也嵌进「流程停下来了：…」），`hint` 是整句的说明；
 * 只有 `agent_unavailable` 有 `hint`，取决于 `pause.detail` 和 `resume_at_ms`。
 */
export function pauseText(t: TFunction, pause: FlowPause, name: string | undefined, formatTime: (ms: number) => string): { label: string; hint?: string } {
  if (pause.reason !== 'agent_unavailable') return { label: pauseLabel(t, pause.reason) }
  const who = name ? { name } : {}
  const anon = name ? '' : 'Anon'
  if (pause.detail === 'refused') {
    const label = t(`flows.agentUnavailable.reason.refused${anon}`, who)
    if (pause.resume_at_ms != null) return { label, hint: t(`flows.agentUnavailable.hint.refusedAt${anon}`, { ...who, time: formatTime(pause.resume_at_ms) }) }
    return { label, hint: t(`flows.agentUnavailable.hint.refused${anon}`, who) }
  }
  // 只有 `not_ready`、`offline` 是「在等那边的 agent」；缺省或不认识的 detail 只写原因，不许诺什么
  if (pause.detail !== 'not_ready' && pause.detail !== 'offline') return { label: pauseLabel(t, pause.reason) }
  const label = t(`flows.agentUnavailable.reason.waiting${anon}`, who)
  return { label, hint: t(`flows.agentUnavailable.hint.waiting${anon}`, who) }
}

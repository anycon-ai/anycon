import type { TFunction } from 'i18next'
import type { AgentInfo, Flow, FlowNode, FlowPause, FlowPauseReason, FlowRun } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { autoModeUnavailable } from '@/features/mirror/agent'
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

function isInvalidSettingsPause(pause: FlowPause): boolean {
  return pause.reason === 'error' && pause.detail === 'invalid_settings'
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
}): { label: string; hint?: string } {
  const label = pauseLabel(t, pause.reason)
  if (!pauseNeedsAgent(pause, context?.roles)) return { label }

  const roleId = pause.node && context?.flow ? stepRole(context.flow.body, pause.node) : undefined
  const role = roleId ? context?.roles[roleId] : undefined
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

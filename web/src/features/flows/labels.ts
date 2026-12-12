import type { TFunction } from 'i18next'
import type { FlowNode, FlowPauseReason } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { isKnownFlowReason } from '@/features/todos/flowReasons'

export const flowRunAnchor = (id: string): string => `flow-run-${id}`

export const BUILTIN_FLOW = 'builtin:plan-build-review'

const builtinSteps = new Set(['plan', 'approve', 'each', 'work', 'build', 'review', 'wrap'])
const builtinRoles = new Set(['planner', 'coder', 'reviewer'])

export function flowName(t: TFunction, id: string, name: string): string {
  return id === BUILTIN_FLOW ? t('flows.builtin.name') : cleanHintText(name, 80) || id
}

export function roleLabel(t: TFunction, flowId: string | null | undefined, name: string, label?: string | null): string {
  return flowId === BUILTIN_FLOW && builtinRoles.has(name) ? t(`flows.builtin.roles.${name}`) : cleanHintText(label) || name
}

export function stepLabel(t: TFunction, flowId: string | null | undefined, node: FlowNode): string {
  switch (node.kind) {
    case 'agent': case 'check': case 'judge': case 'choice':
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

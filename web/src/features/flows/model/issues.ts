import type { TFunction } from 'i18next'
import type { Flow, FlowCond, FlowIssue, FlowNode } from '@/protocol'
import { blocks, isStep } from './outline'

export const operators = ['eq', 'ne', 'lt', 'le', 'gt', 'ge'] as const
const codes = ['format', 'unsupported', 'size', 'id', 'role', 'field', 'ref', 'cond', 'map_over', 'gate_of', 'empty', 'too_many_dispatches', 'ungated_map', 'parallel_gate', 'too_parallel']

export const knownIssue = (issue: FlowIssue) => codes.includes(issue.code)

export function issueText(t: TFunction, issue: FlowIssue) {
  return knownIssue(issue) ? t(`flows.issue.${issue.code}`) : t('flows.issue.unknown', { code: issue.code })
}

// 路径保留下标和字段名，区分整份定义、角色和步骤里的同名字段。
export function issueTarget(issue: FlowIssue) {
  const path = issue.field ?? (issue.code === 'id' ? 'id' : '')
  if (issue.node) return { row: 'step', id: issue.node, path }
  const role = /^roles\.([^.]+)(?:\.(.+))?$/.exec(path)
  if (role) return { row: 'role', id: role[1], path: role[2] ?? 'id' }
  return { row: 'flow', path }
}

const knownCondition = (cond: FlowCond) => cond.all.every(test => operators.some(op => op === test.op))

export function knownStep(node: FlowNode) {
  if (!isStep(node)) return false
  switch (node.kind) {
    case 'agent': return (node.changes == null || ['keep', 'discard'].includes(node.changes)) &&
      Object.values(node.outputs ?? {}).every(o => ['text', 'list', 'enum', 'number'].includes(o.type))
    case 'gate': return ['review', 'confirm', 'question'].includes(node.form)
    case 'loop': return knownCondition(node.until)
    case 'choice': return node.branches.every(b => knownCondition(b.when))
    default: return true
  }
}

export function understood(flow: Flow, parallel: boolean): boolean {
  const known = (body: FlowNode[]): boolean => body.every(node => knownStep(node) && (parallel || node.kind !== 'parallel') && blocks(node).every(known))
  return flow.format === 1 && known(flow.body)
}

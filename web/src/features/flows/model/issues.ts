import type { TFunction } from 'i18next'
import type { Flow, FlowCond, FlowIssue, FlowNode } from '@/protocol'
import { blocks, isStep, locate } from './outline'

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

/** 必填项还空着时缺的是什么：行上写「待填写」并说缺什么，和「需要修改」分开。 */
export type Missing = 'name' | 'prompt' | 'role' | 'check' | 'question' | 'list' | 'condition' | 'steps' | 'input'

const blank = (text?: string | null) => !text?.trim()

// 节点的问题代码不区分「空着」和「填错了」，所以按问题的字段去看定义里那个值是不是空的；对不上的都算填错了。
export function missing(flow: Flow, issue: FlowIssue): Missing | undefined {
  const field = issue.field ?? ''
  if (!issue.node) {
    if (issue.code === 'field' && field === 'name' && blank(flow.name)) return 'name'
    if (issue.code === 'empty' && field === 'body' && !flow.body.length) return 'steps'
    return
  }
  const step = locate(flow, issue.node)?.step
  if (!step) return
  if (issue.code === 'empty') {
    const branch = /^branches\[(\d+)\]\.body$/.exec(field)
    if (branch) return step.kind === 'parallel' && !step.branches[Number(branch[1])]?.body.length ? 'steps' : undefined
    return blocks(step).every(body => !body.length) ? 'steps' : undefined
  }
  const input = /^inputs\[(\d+)\]\.ref$/.exec(field)
  if (input && issue.code === 'ref') {
    return (step.kind === 'agent' || step.kind === 'judge') && !step.inputs?.[Number(input[1])]?.ref.step ? 'input' : undefined
  }
  // 条件：一个比较都没有，或者某个比较还没选字段。
  const test = /^(until|branches\[(\d+)\]\.when)(?:\[(\d+)\]\.ref)?$/.exec(field)
  if (test && (issue.code === 'field' || issue.code === 'ref')) {
    const cond = step.kind === 'loop' && test[1] === 'until' ? step.until
      : step.kind === 'choice' && test[2] !== undefined ? step.branches[Number(test[2])]?.when : undefined
    if (!cond) return
    if (test[3] === undefined) return issue.code === 'field' && !cond.all.length ? 'condition' : undefined
    return issue.code === 'ref' && !cond.all[Number(test[3])]?.ref.step ? 'condition' : undefined
  }
  switch (step.kind) {
    case 'agent':
      if (field === 'prompt' && issue.code === 'field' && blank(step.prompt)) return 'prompt'
      if (field === 'role' && issue.code === 'role' && !step.role) return 'role'
      return
    case 'check': return field === 'name' && issue.code === 'field' && !step.name ? 'check' : undefined
    case 'judge': return field === 'question' && issue.code === 'field' && blank(step.question) ? 'question' : undefined
    case 'gate':
      if (field === 'note' && issue.code === 'field' && step.form === 'question' && blank(step.note)) return 'question'
      if (field === 'of' && step.form === 'review' && !step.of?.step) return 'list'
      return
    case 'map': return field === 'over' && issue.code === 'ref' && !step.over.step ? 'list' : undefined
    default: return
  }
}

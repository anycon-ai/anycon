import type { Flow, FlowOutput, FlowRef } from '@/protocol'
import { locate, rows, type Position, type Row, type Step } from './outline'

export interface Candidate {
  ref: FlowRef
  output: FlowOutput
  previous: boolean
  source: Step
}

export function outputs(flow: Flow, step: Step, visited = new Set<Step>()): Record<string, FlowOutput> {
  if (visited.has(step)) return {}
  visited.add(step)
  switch (step.kind) {
    case 'agent': return step.outputs ?? {}
    case 'check': return { result: { type: 'enum', values: ['pass', 'fail'] }, output: { type: 'text' } }
    case 'judge': return { value: { type: 'enum', values: step.values }, reason: { type: 'text' } }
    case 'gate':
      if (step.form === 'question') {
        const fields: Record<string, FlowOutput> = { answer: { type: 'text' } }
        if (step.options?.length) fields.choice = { type: 'enum', values: step.options.map(o => o.value) }
        return fields
      }
      if (step.form === 'review' && step.of) {
        const source = locate(flow, step.of.step)
        const list = source && outputs(flow, source.step, visited)[step.of.field]
        if (list?.type === 'list') return { approved: list }
      }
      return {}
    default: return {}
  }
}

// daemon.md § 30.3：分支占嵌套层级，不占执行位置。比较所属块时跳过分支，比较互斥性时保留。
const owner = (row: Row) => row.parents.findLast(p => p.row.step.kind !== 'choice' && p.row.step.kind !== 'parallel')?.row

export function candidates(flow: Flow, pos: Position, use: 'inputs' | 'over' | 'of' | 'until' | 'when'): Candidate[] {
  const list = rows(flow.body)
  const here = typeof pos === 'number' ? list[pos] : list.find(r => r.step.id === pos)
  if (!here) return []
  const block = owner(here)
  const result: Candidate[] = []
  for (const source of list) {
    if (source === here) continue
    const parent = owner(source)
    let previous = false
    if (use === 'until') {
      if (parent !== here || here.step.kind !== 'loop') continue
    } else {
      if (parent && !here.parents.some(p => p.row === parent)) continue
      const exclusive = source.parents.some(a => here.parents.some(b => a.row === b.row && a.branch !== b.branch))
      previous = exclusive || source.order > here.order
      if (previous && !(use === 'inputs' && parent === block && block?.step.kind === 'loop')) continue
    }
    for (const [field, output] of Object.entries(outputs(flow, source.step))) {
      switch (use) {
        case 'of': case 'over': if (output.type !== 'list') continue
          break
        case 'when': case 'until': if (output.type !== 'number' && output.type !== 'enum') continue
          break
      }
      result.push({ source: source.step, ref: { step: source.step.id, field }, output, previous })
    }
  }
  return result
}

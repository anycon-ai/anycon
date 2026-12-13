import type { Flow, FlowNode } from '@/protocol'
import { blocks, locate, rows, type Position, type Row, type Step } from './outline'

export type Target = { after: Position } | { parent?: Position; branch?: number }

function depth(step: FlowNode): number {
  const contents = blocks(step)
  return contents.length ? 1 + Math.max(0, ...contents.flat().map(depth)) : 0
}

export function insert(flow: Flow, target: Target, step: Step): Flow {
  const copy = structuredClone(flow)
  if (rows(copy.body).length + rows([step]).length > 64 || locate(copy, step.id)) return flow
  if ('after' in target) {
    const row = locate(copy, target.after)
    if (!row || row.parents.length + depth(step) > 4) return flow
    row.body.splice(row.index + 1, 0, step)
  } else if (target.parent !== undefined) {
    const row = locate(copy, target.parent)
    if (!row || row.parents.length + 1 + depth(step) > 4) return flow
    const body = blocks(row.step, true)[target.branch ?? 0]
    if (!body) return flow
    body.push(step)
  } else copy.body.push(step)
  return copy
}

// § 17.5 移动。先找落点，换位时用移除之前的相邻下标。
function destination(row: Row, delta: -1 | 1, write: boolean) {
  const up = delta === -1
  const index = row.index + delta
  const adjacent = row.body[index]
  if (adjacent) {
    const contents = blocks(adjacent, write)
    const body = contents.at(up ? -1 : 0)
    if (!body) return { body: row.body, index }
    if (row.parents.length + 1 + depth(row.step) > 4) return
    return { body, index: up ? body.length : 0 }
  }
  const parent = row.parents.at(-1)
  if (!parent) return
  const body = blocks(parent.row.step, write)[parent.branch + delta]
  if (body) return { body, index: up ? body.length : 0 }
  return { body: parent.row.body, index: parent.row.index + (up ? 0 : 1) }
}

export const canMove = (row: Row, delta: -1 | 1) => !!destination(row, delta, false)

export function moveWithPosition(flow: Flow, pos: Position, delta: -1 | 1) {
  const copy = structuredClone(flow)
  const row = locate(copy, pos)
  if (!row) return
  const target = destination(row, delta, true)
  if (!target) return
  row.body.splice(row.index, 1)
  target.body.splice(target.index, 0, row.step)
  return { flow: copy, order: rows(copy.body).findIndex(r => r.step === row.step) }
}

export function move(flow: Flow, pos: Position, delta: -1 | 1): Flow {
  return moveWithPosition(flow, pos, delta)?.flow ?? flow
}

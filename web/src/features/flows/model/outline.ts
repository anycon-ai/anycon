import type { Flow, FlowNode, FlowRef } from '@/protocol'

export type Step = Exclude<FlowNode, { kind: 'unknown' }>
export type Kind = Step['kind']
export type Construct = Extract<Step, { kind: 'loop' | 'choice' | 'map' | 'parallel' }>
export type Position = string | number

export function isStep(node: FlowNode): node is Step {
  return ['agent', 'gate', 'check', 'judge', 'loop', 'map', 'choice', 'parallel'].includes(node.kind)
}

export function identifier(title: string, fallback: Kind | 'role' | 'option' | 'field', taken: Iterable<string>): string {
  const base = title.replace(/[^a-zA-Z0-9]+/gu, '_').toLowerCase().replace(/^_|_$/g, '').slice(0, 24).replace(/_$/, '') || fallback
  const ids = new Set(taken)
  let id = base
  for (let i = 2; ids.has(id); ++i) id = base + '_' + i
  return id
}

export function newStep(kind: Kind, flow: Flow, title = ''): Step {
  const common = { id: identifier(title, kind, rows(flow.body).map(r => r.step.id)), ...(title && { title }) }
  switch (kind) {
    case 'agent': return { ...common, kind, role: Object.keys(flow.roles)[0] ?? '', prompt: '' }
    case 'gate': return { ...common, kind, form: 'confirm' }
    case 'check': return { ...common, kind, name: '' }
    case 'judge': return { ...common, kind, question: '', values: ['yes', 'no'] }
    case 'loop': return { ...common, kind, max: 3, until: { all: [] }, body: [] }
    case 'map': return { ...common, kind, max: 1, over: { step: '', field: '' }, body: [] }
    case 'parallel': return { ...common, kind, branches: [{ body: [] }, { body: [] }] }
    case 'choice': return { ...common, kind, branches: [{ when: { all: [] }, body: [] }], otherwise: [] }
  }
}

export interface Row {
  step: Step
  body: FlowNode[]
  index: number
  order: number
  parents: { row: Row; branch: number }[]
}

// 否则始终有一个添加位置。只有写入副本时才补齐协议中省略的空数组。
export function blocks(node: FlowNode, write = false): FlowNode[][] {
  switch (node.kind) {
    case 'loop': case 'map': return [node.body]
    case 'parallel': return node.branches.map(b => b.body)
    case 'choice': return [
      ...node.branches.map(b => write ? b.body ??= [] : b.body ?? []),
      write ? node.otherwise ??= [] : node.otherwise ?? [],
    ]
    default: return []
  }
}

export function rows(body: FlowNode[]): Row[] {
  const result: Row[] = []
  function walk(body: FlowNode[], parents: Row['parents']) {
    body.forEach((step, index) => {
      if (!isStep(step)) return
      const row = { step, index, body, parents, order: result.length }
      result.push(row)
      blocks(step).forEach((children, branch) => walk(children, [...parents, { row, branch }]))
    })
  }
  walk(body, [])
  return result
}

// 草稿中可能有重复或不合规的 id，编辑时也能按大纲顺序定位。
export function locate(flow: Flow, pos: Position) {
  const list = rows(flow.body)
  return typeof pos === 'number' ? list[pos] : list.find(r => r.step.id === pos)
}

export function references(step: Step): FlowRef[] {
  switch (step.kind) {
    case 'agent': case 'judge': return step.inputs?.map(i => i.ref) ?? []
    case 'loop': return step.until.all.map(test => test.ref)
    case 'choice': return step.branches.flatMap(b => b.when.all.map(test => test.ref))
    case 'map': return [step.over]
    case 'gate': return step.of ? [step.of] : []
    default: return []
  }
}

export function consumers(flow: Flow, removed: FlowNode[]): Step[] {
  const ids = new Set(rows(removed).map(r => r.step.id))
  return rows(flow.body).map(r => r.step).filter(s => !ids.has(s.id) && references(s).some(ref => ids.has(ref.step)))
}

export function renameStep(flow: Flow, pos: Position, id: string): Flow {
  const copy = structuredClone(flow)
  const row = locate(copy, pos)
  if (!row || locate(copy, id)) return flow
  const old = row.step.id
  row.step.id = id
  if (!locate(copy, old)) {
    for (const { step } of rows(copy.body)) for (const ref of references(step)) if (ref.step === old) ref.step = id
  }
  return copy
}

export function renameRole(flow: Flow, name: string, id: string): Flow {
  if (!Object.hasOwn(flow.roles, name) || Object.hasOwn(flow.roles, id)) return flow
  const copy = structuredClone(flow)
  copy.roles = Object.fromEntries(Object.entries(copy.roles).map(([key, role]) => {
    if (role.differ_from === name) role.differ_from = id
    return [key === name ? id : key, role]
  }))
  for (const { step } of rows(copy.body)) {
    if (step.kind === 'agent' && step.role === name) step.role = id
    if ((step.kind === 'parallel' || step.kind === 'map') && step.resolve?.role === name) step.resolve.role = id
  }
  return copy
}

export function duplicate(flow: Flow, pos: Position): Flow {
  const copy = structuredClone(flow)
  const row = locate(copy, pos)
  if (!row) return flow
  const block = structuredClone(row.step)
  const nested = rows([block])
  const used = rows(copy.body).map(r => r.step.id)
  if (used.length + nested.length > 64) return flow
  const remap = new Map<string, string>()
  for (const { step } of nested) {
    const id = identifier(step.title || step.id, step.kind, used)
    used.push(id)
    remap.set(step.id, id)
    step.id = id
  }
  for (const { step } of nested) for (const ref of references(step)) ref.step = remap.get(ref.step) ?? ref.step
  row.body.splice(row.index + 1, 0, block)
  return copy
}

export function remove(flow: Flow, pos: Position): Flow {
  const copy = structuredClone(flow)
  const row = locate(copy, pos)
  if (!row) return flow
  row.body.splice(row.index, 1)
  return copy
}

export function addReview(flow: Flow, pos: Position): Flow {
  const copy = structuredClone(flow)
  const row = locate(copy, pos)
  if (!row || row.step.kind !== 'map' || rows(copy.body).length >= 64) return flow
  const gate = newStep('gate', copy)
  row.body.splice(row.index, 0, { kind: 'gate', id: gate.id, form: 'review', of: row.step.over })
  row.step.over = { step: gate.id, field: 'approved' }
  return copy
}

// 校验和保存使用相同定义；输入中的串行值不需要立刻丢掉冲突设置。
export function normalizeFlow(flow: Flow): Flow {
  if (!rows(flow.body).some(r => r.step.kind === 'map' && r.step.parallel === 1)) return flow
  const copy = structuredClone(flow)
  for (const { step } of rows(copy.body)) if (step.kind === 'map' && step.parallel === 1) {
    delete step.parallel
    delete step.resolve
  }
  return copy
}

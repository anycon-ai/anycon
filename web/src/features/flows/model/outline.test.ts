import { expect, it } from 'vitest'
import type { Flow, FlowNode } from '@/protocol'
import { addReview, consumers, duplicate, identifier, locate, newStep, normalizeFlow, references, remove, renameRole, renameStep, rows } from './outline'
import { canMove, insert, move } from './move'

const check = (id: string): Extract<FlowNode, { kind: 'check' }> => ({ kind: 'check', id, name: 'test' })
const ref = (step: string) => ({ step, field: 'items' })
const test = (step: string) => ({ all: [{ ref: ref(step), op: 'eq' as const, value: 'ok' }] })
const loop = (...body: FlowNode[]): Extract<FlowNode, { kind: 'loop' }> => ({ kind: 'loop', id: 'l', until: test('a'), max: 3, body })
const map = (...body: FlowNode[]): Extract<FlowNode, { kind: 'map' }> => ({ kind: 'map', id: 'm', over: ref('a'), max: 3, body })
const choice = (a?: FlowNode[], b?: FlowNode[], otherwise?: FlowNode[]): FlowNode => ({
  id: 'c', kind: 'choice', branches: [{ when: test('a'), body: a }, { when: test('a'), body: b }], otherwise,
})
const flow = (...body: FlowNode[]): Flow => ({ format: 1, name: '', roles: { a: {}, b: { differ_from: 'a' } }, body })
const x = check('x'), y = check('y'), z = check('z')

it('generates ASCII ids before lowercasing and numbers every collision', () => {
  expect(identifier(' _A x--B4中文_', 'role', [])).toBe('a_x_b4')
  expect(identifier('?!…---__', 'choice', [])).toBe('choice')
  expect(identifier('A'.repeat(23) + '--Z', 'role', [])).toBe('a'.repeat(23))
  expect(identifier('___Run - -_ 试!!!A1__', 'gate', ['run_a1', 'run_a1_2'])).toBe('run_a1_3')
  expect(identifier('K中文', 'role', ['role', 'role_2', 'role_3'])).toBe('role_4')
  expect(identifier('A'.repeat(40), 'agent', ['a'.repeat(24)])).toBe('a'.repeat(24) + '_2')
  expect(identifier('', 'check', [])).toBe('check')
  expect(newStep('judge', flow(), '好')).toMatchObject({ id: 'judge', values: ['yes', 'no'] })
})

it('inserts after a row, in empty branches and at the end without mutating the source', () => {
  const original = flow(choice())
  let f = insert(original, { parent: 'c', branch: 2 }, x)
  f = insert(f, { after: 'x' }, y)
  f = insert(f, { parent: 'c' }, z)
  expect(insert(f, {}, map())).toEqual(flow(choice([z], [], [x, y]), map()))
  expect(original).toEqual(flow(choice()))
  expect(insert(f, {}, x)).toBe(f)
  expect(remove(f, 'c')).toEqual(flow())
  expect(remove(f, 'x')).toEqual(flow(choice([z], [], [y])))
})

it('swaps leaves and stops at the outer ends', () => {
  const f = flow(x, y)
  expect(move(f, 'x', -1)).toBe(f)
  expect(move(f, 'y', 1)).toBe(f)
  expect(move(f, 'y', -1)).toEqual(flow(y, x))
  expect(move(f, 'x', 1)).toEqual(flow(y, x))
})
it.each([['loop', loop], ['map', map]] as const)('enters and exits either end of %s', (_, block) => {
  const f = flow(x, block(y), z)
  const down = move(f, 'x', 1)
  expect(down).toEqual(flow(block(x, y), z))
  expect(move(down, 'x', -1)).toEqual(f)
  const up = move(f, 'z', -1)
  expect(up).toEqual(flow(x, block(y, z)))
  expect(move(up, 'z', 1)).toEqual(f)
})
it('visits every branch including omitted otherwise in both directions', () => {
  const stages = [
    flow(x, choice([y], [z], [])), flow(choice([x, y], [z], [])), flow(choice([y, x], [z], [])),
    flow(choice([y], [x, z], [])), flow(choice([y], [z, x], [])), flow(choice([y], [z], [x])),
    flow(choice([y], [z], []), x),
  ]
  stages.slice(1).forEach((next, i) => {
    expect(move(stages[i]!, 'x', 1)).toEqual(next)
    expect(move(next, 'x', -1)).toEqual(stages[i])
  })
  expect(move(flow(choice(), x), 'x', -1)).toEqual(flow(choice([], [], [x])))
})
it('moves whole constructs and checks the deepest child, counting choice', () => {
  const inner = { ...loop(x), id: 'inner' }
  const f = flow(loop(map(choice([y]), inner)))
  expect(move(f, 'inner', -1)).toEqual(flow(loop(map(choice([y], [], [inner])))))
  const deep = flow(loop(map(choice(), { ...inner, body: [{ ...map(x), id: 'deep' }] })))
  expect(canMove(locate(deep, 'inner')!, -1)).toBe(false)
  expect(move(deep, 'inner', -1)).toBe(deep)
  expect(insert(deep, { parent: 'deep' }, newStep('choice', deep))).toBe(deep)
  expect(insert(deep, { parent: 'deep' }, y)).not.toBe(deep)
})
const tree = flow(loop(
  { kind: 'agent', id: 'a', prompt: '', role: 'a', inputs: [{ ref: ref('external') }] },
  choice([map({ kind: 'gate', id: 'g', form: 'review', of: ref('a') })], [], [
    { kind: 'judge', id: 'j', inputs: [{ ref: ref('a') }], values: [], question: '' },
  ]),
), { kind: 'agent', id: 'out', role: 'a', prompt: '', inputs: [{ ref: ref('a') }] })
const refs = (f: Flow) => rows(f.body).flatMap(r => references(r.step).map(ref => ref.step))
it('duplicates with fresh internal references only', () => {
  const f = duplicate(tree, 'l')
  expect(rows(f.body).map(r => r.step.id)).toEqual(['l', 'a', 'c', 'm', 'g', 'j', 'l_2', 'a_2', 'c_2', 'm_2', 'g_2', 'j_2', 'out'])
  expect(refs(f).slice(7)).toEqual(['a_2', 'external', 'a_2', 'a_2', 'a_2', 'a_2', 'a_2', 'a'])
  expect(consumers(tree, [tree.body[0]!]).map(s => s.id)).toEqual(['out'])
  expect(refs(remove(tree, 'l'))).toEqual(['a'])
})
it('renames steps and roles independently across every reference site', () => {
  const f = renameRole(renameStep(tree, 'a', 'new'), 'a', 'writer')
  expect(refs(f)).toEqual(['new', 'external', 'new', 'new', 'new', 'new', 'new', 'new'])
  expect(locate(f, 'new')?.step).toMatchObject({ role: 'writer' })
  expect(locate(f, 'out')?.step).toMatchObject({ role: 'writer' })
  expect(f.roles).toEqual({ writer: {}, b: { differ_from: 'writer' } })
  expect(renameStep(f, 'new', 'j')).toBe(f)
  expect(renameRole(f, 'writer', 'b')).toBe(f)
  expect(locate(tree, 'a')).toBeDefined()
})
it('inserts review in place and respects the size limit', () => {
  expect(addReview(flow(loop(map(x))), 'm')).toEqual(flow(loop(
    { kind: 'gate', id: 'gate', form: 'review', of: ref('a') }, { ...map(x), over: { step: 'gate', field: 'approved' } },
  )))
  const f = flow(map(), ...Array.from({ length: 63 }, (_, i) => check(String(i))))
  expect(addReview(f, 'm')).toBe(f)
  expect(insert(f, {}, x)).toBe(f)
  expect(duplicate(f, 'm')).toBe(f)
})

it.each([
  ['move', (f: Flow) => move(f, 'm', 1)],
  ['duplicate', (f: Flow) => duplicate(f, 'l')],
  ['renameRole', (f: Flow) => renameRole(f, 'a', 'writer')],
  ['addReview', (f: Flow) => addReview(f, 'm')],
  ['remove', (f: Flow) => remove(f, 'c')],
] as const)('%s leaves the original definition intact', (_, apply) => {
  const input = structuredClone(tree)
  expect(apply(input)).not.toEqual(tree)
  expect(input).toEqual(tree)
})

const parallel = (...bodies: FlowNode[][]): Extract<FlowNode, { kind: 'parallel' }> => ({ kind: 'parallel', id: 'p', branches: bodies.map(body => ({ body })) })

it('creates parallel IDs and two empty parts without a resolver', () => {
  expect(newStep('parallel', flow())).toEqual({ id: 'parallel', kind: 'parallel', branches: [{ body: [] }, { body: [] }] })
  expect(newStep('parallel', flow(newStep('parallel', flow()))).id).toBe('parallel_2')
})

it('moves through all parallel parts, entering and leaving from either end', () => {
  const stages = [flow(x, parallel([y], [z])), flow(parallel([x, y], [z])), flow(parallel([y, x], [z])),
    flow(parallel([y], [x, z])), flow(parallel([y], [z, x])), flow(parallel([y], [z]), x)]
  stages.slice(1).forEach((next, i) => {
    expect(move(stages[i]!, 'x', 1)).toEqual(next)
    expect(move(next, 'x', -1)).toEqual(stages[i])
  })
})

it('counts parallel nesting when moving and inserting whole constructs', () => {
  const f = flow(loop(map(parallel([], []), { ...loop(), id: 'inner', body: [{ ...map(x), id: 'deep' }] })))
  expect(canMove(locate(f, 'inner')!, -1)).toBe(false)
  expect(move(f, 'inner', -1)).toBe(f)
  expect(insert(f, { parent: 'deep' }, newStep('parallel', f))).toBe(f)
  expect(insert(f, { parent: 'deep' }, y)).not.toBe(f)
})

it('renames resolver roles in parallel and map steps and copies their internal references', () => {
  const f = flow({ ...parallel([x], [{ kind: 'agent', id: 'a', role: 'a', prompt: '', inputs: [{ ref: ref('x') }] }]), resolve: { role: 'a' } }, { ...map(), resolve: { role: 'a' }, parallel: 2 })
  const renamed = renameRole(f, 'a', 'writer')
  expect(locate(renamed, 'p')?.step).toMatchObject({ resolve: { role: 'writer' } })
  expect(locate(renamed, 'm')?.step).toMatchObject({ resolve: { role: 'writer' } })
  expect(locate(duplicate(f, 'p'), 'a_2')?.step).toMatchObject({ inputs: [{ ref: ref('x_2') }] })
})

it('normalizes nested serial maps without mutating their draft or concurrent siblings', () => {
  const serial = { ...map(), parallel: 1, resolve: { role: 'a', retries: 2 } }
  const concurrent = { ...map(), id: 'other', parallel: 2, resolve: { role: 'a' } }
  const draft = flow(loop(parallel([serial], [concurrent])))
  const normalized = normalizeFlow(draft)
  expect(locate(normalized, 'm')?.step).not.toHaveProperty('parallel')
  expect(locate(normalized, 'm')?.step).not.toHaveProperty('resolve')
  expect(locate(draft, 'm')?.step).toMatchObject(serial)
  expect(locate(normalized, 'other')?.step).toEqual(concurrent)
})

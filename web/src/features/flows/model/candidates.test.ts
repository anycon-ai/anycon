import { expect, it } from 'vitest'
import type { Flow, FlowNode } from '@/protocol'
import { candidates } from './candidates'

const agent = (id: string): FlowNode => ({ kind: 'agent', id, role: 'a', prompt: '', outputs: { n: { type: 'number' }, l: { type: 'list', fields: ['title'], max_items: 6 } } })
const when = { all: [] }
const over = { step: 'first', field: 'l' }
const inner: FlowNode = { kind: 'choice', id: 'c', branches: [
  { when, body: [agent('left')] },
  { when, body: [agent('mid'), { kind: 'map', id: 'm', over, max: 1, body: [agent('inside')] }] },
], otherwise: [agent('right')] }
const body = [agent('early'), inner, agent('late')]
const f: Flow = { name: '', format: 1, roles: {}, body: [
  agent('first'), { kind: 'loop', id: 'loop', body, max: 3, until: when }, agent('end'),
] }
const visible = (id: string, use: Parameters<typeof candidates>[2] = 'inputs', flow = f) =>
  [...new Set(candidates(flow, id, use).map(c => (c.previous ? '-' : '') + c.source.id))]
it('resolves later and sibling steps as previous only in the same loop', () => {
  expect(visible('mid')).toEqual(['first', 'early', '-left', '-right', '-late'])
  expect(visible('right')).toEqual(['first', 'early', '-left', '-mid', '-late'])
  expect(visible('late')).toEqual(['first', 'early', 'left', 'mid', 'right'])
  expect(visible('early')).toEqual(['first', '-left', '-mid', '-right', '-late'])
  expect(visible('inside')).toEqual(['first', 'early', 'mid'])
  expect(visible('end')).toEqual(['first'])
  for (const flow of [{ ...f, body }, { ...f, body: [{ ...agent('a') }, { kind: 'map', id: 'outer', max: 1, over, body }] }] satisfies Flow[]) {
    expect(visible('mid', 'inputs', flow)).toEqual(flow.body.length === 3 ? ['early'] : ['a', 'early'])
  }
})
it('limits conditions and list references to visible fields of the right type', () => {
  for (const use of ['of', 'over', 'when'] as const) {
    expect(visible('mid', use)).toEqual(['first', 'early'])
    expect(candidates(f, 'mid', use).map(c => c.ref.field)).toEqual(Array(2).fill(use === 'when' ? 'n' : 'l'))
  }
  expect(visible('c', 'when')).toEqual(['first', 'early'])
  expect(visible('loop', 'until')).toEqual(['early', 'left', 'mid', 'right', 'late'])
  expect(candidates(f, 'loop', 'until').every(c => c.output.type === 'number')).toBe(true)
})
it('covers implicit outputs, chained reviews and broken cycles', () => {
  const review = (id: string, step: string): FlowNode => ({ kind: 'gate', form: 'review', id, of: step === 'first' ? over : { step, field: 'approved' } })
  const flow: Flow = { ...f, body: [agent('first'), review('g', 'first'), review('g2', 'g'), review('self', 'self'),
    { kind: 'gate', form: 'question', id: 'q', options: [{ value: 'a' }, { value: 'b' }] },
    { kind: 'gate', form: 'question', id: 'text' }, { kind: 'gate', form: 'confirm', id: 'ok' },
    { kind: 'check', name: '', id: 'test' }, { kind: 'judge', values: ['x', 'y'], id: 'j', question: '' }, agent('end')] }
  expect(candidates(flow, 'end', 'inputs').map(c => c.ref.field)).toEqual(['n', 'l', 'approved', 'approved', 'answer', 'choice', 'answer', 'result', 'output', 'value', 'reason'])
  expect(candidates(flow, 'end', 'over').map(c => c.output)).toEqual(Array(3).fill({ type: 'list', fields: ['title'], max_items: 6 }))
  expect(candidates(flow, 'end', 'when').map(c => c.output)).toEqual([{ type: 'number' }, ...[['a', 'b'], ['pass', 'fail'], ['x', 'y']].map(values => ({ type: 'enum', values }))])
})

it('does not offer later outer-loop outputs to the inner loop', () => {
  const flow: Flow = { ...f, body: [
    { kind: 'loop', id: 'outer', max: 3, until: when, body: [
      agent('before'),
      { kind: 'loop', id: 'inner', max: 2, until: when, body: [agent('here'), agent('later')] },
      agent('after'),
    ] },
  ] }
  expect(visible('here', 'inputs', flow)).toEqual(['before', '-later'])
  expect(visible('after', 'inputs', flow)).toEqual(['before'])
})

it('tracks mutually exclusive paths through both choices in a nested choice', () => {
  const nested: FlowNode = { kind: 'choice', id: 'outer', branches: [
    { when, body: [agent('first'), inner, agent('joined')] },
  ], otherwise: [agent('alternative')] }
  const flow = { ...f, body: [nested, agent('last')] }
  expect(visible('mid', 'inputs', flow)).toEqual(['first'])
  expect(visible('alternative', 'inputs', flow)).toEqual([])
  expect(visible('joined', 'inputs', flow)).toEqual(['first', 'left', 'mid', 'right'])
  expect(visible('last', 'inputs', flow)).toEqual(['first', 'left', 'mid', 'right', 'joined', 'alternative'])
  const loop: Flow = { ...f, body: [{ kind: 'loop', id: 'l', max: 2, until: when, body: [nested] }] }
  expect(visible('mid', 'inputs', loop)).toEqual(['first', '-left', '-right', '-joined', '-alternative'])
  expect(visible('c', 'when', loop)).toEqual(['first'])
})

it('treats parallel parts like choice paths, including previous-loop references', () => {
  const p: FlowNode = { kind: 'parallel', id: 'p', branches: [
    { body: [agent('left'), agent('here')] }, { body: [agent('right')] },
  ] }
  const parallelFlow: Flow = { ...f, body: [agent('before'), p, agent('after')] }
  expect(visible('here', 'inputs', parallelFlow)).toEqual(['before', 'left'])
  expect(visible('right', 'inputs', parallelFlow)).toEqual(['before'])
  expect(visible('after', 'inputs', parallelFlow)).toEqual(['before', 'left', 'here', 'right'])
  const repeated: Flow = { ...f, body: [{ kind: 'loop', id: 'loop', max: 2, until: when, body: [p] }] }
  expect(visible('here', 'inputs', repeated)).toEqual(['left', '-right'])
  expect(visible('right', 'inputs', repeated)).toEqual(['-left', '-here'])
  expect(visible('loop', 'until', repeated)).toEqual(['left', 'here', 'right'])
})

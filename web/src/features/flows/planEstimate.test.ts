import { describe, expect, it } from 'vitest'
import type { Flow, FlowNode } from '@/protocol'
import { builtinFlow, flowRun } from '@/test/factories'
import { dispatchRange, limitLevel, planRoles, remaining, roleShares } from './planEstimate'

describe('dispatchRange', () => {
  it.each([[0, 1, 1], [1, 3, 7], [2, 5, 13], [12, 25, 73]])('%i steps', (items, min, max) => {
    expect(dispatchRange(items)).toEqual({ min, max })
  })
})

describe('limitLevel', () => {
  const range = dispatchRange(2)

  it.each([[4, 'short'], [5, 'maybe'], [12, 'maybe'], [13, undefined], [0, 'short']] as const)('%i left', (left, level) => {
    expect(limitLevel(range, left)).toBe(level)
  })

  it('fits exactly when nothing but the final check is left', () => {
    expect(limitLevel(dispatchRange(0), 1)).toBeUndefined()
    expect(limitLevel(dispatchRange(0), 0)).toBe('short')
  })

  it('says nothing about unknown values or a missing cap', () => {
    expect(limitLevel(undefined, 0)).toBeUndefined()
    expect(limitLevel(range, undefined)).toBeUndefined()
    expect(remaining(undefined, 3)).toBeUndefined()
    expect(remaining(100, undefined)).toBeUndefined()
    expect(remaining(10, 12)).toBe(0)
  })
})

describe('roleShares', () => {
  const roles = { final: 'planner', build: 'coder', review: 'reviewer' }

  it('splits the range by role', () => {
    expect(Object.fromEntries(roleShares(roles, 2))).toEqual({ planner: { min: 1, max: 1 }, coder: { min: 2, max: 6 }, reviewer: { min: 2, max: 6 } })
    expect(Object.fromEntries(roleShares(roles, 0))).toEqual({ planner: { min: 1, max: 1 } })
  })

  it('adds up a role that does several steps', () => {
    expect(Object.fromEntries(roleShares({ final: 'a', build: 'a', review: 'a' }, 2))).toEqual({ a: dispatchRange(2) })
  })
})

type Kind<K extends FlowNode['kind']> = Extract<FlowNode, { kind: K }>

/** 内置模板的一份副本，改过之后应当不再认得。 */
function changed(edit: (parts: { flow: Flow; map: Kind<'map'>; loop: Kind<'loop'>; build: Kind<'agent'>; wrap: Kind<'agent'> }) => void): Flow {
  const flow = builtinFlow()
  const map = flow.body[2] as Kind<'map'>
  const loop = map.body[0] as Kind<'loop'>
  edit({ flow, map, loop, build: loop.body[0] as Kind<'agent'>, wrap: flow.body[3] as Kind<'agent'> })
  return flow
}

describe('planRoles', () => {
  const run = flowRun()
  const gate = { node: 'approve', seq: 2, form: 'review' } as const

  it('matches only the loaded built-in plan approval', () => {
    expect(planRoles(run, gate, builtinFlow())).toEqual({ final: 'planner', build: 'coder', review: 'reviewer' })
    expect(planRoles(run, gate, undefined)).toBeUndefined()
    expect(planRoles(flowRun({ flow_id: 'mine' }), gate, builtinFlow())).toBeUndefined()
    expect(planRoles(run, { ...gate, node: 'other' }, builtinFlow())).toBeUndefined()
    expect(planRoles(run, { ...gate, form: 'confirm' }, builtinFlow())).toBeUndefined()
  })

  it('takes the role names from the definition', () => {
    const flow = changed(({ build, wrap }) => { build.role = 'writer'; wrap.role = 'judge' })
    expect(planRoles(run, gate, flow)).toEqual({ final: 'judge', build: 'writer', review: 'reviewer' })
  })

  it.each<[string, Parameters<typeof changed>[0]]>([
    ['no final step', ({ flow }) => { flow.body.pop() }],
    ['an extra step before the items', ({ flow }) => { flow.body.splice(2, 0, { kind: 'agent', id: 'extra', role: 'planner', prompt: 'x' }) }],
    ['parallel items', ({ map }) => { map.parallel = 2 }],
    ['a resolver', ({ map }) => { map.resolve = { role: 'coder' } }],
    ['another item maximum', ({ map }) => { map.max = 13 }],
    ['another loop maximum', ({ loop }) => { loop.max = 4 }],
    ['review before build', ({ loop }) => { loop.body.reverse() }],
    ['a step with retries', ({ build }) => { build.retries = 1 }],
    ['a final step with retries', ({ wrap }) => { wrap.retries = 1 }],
  ])('rejects %s', (_, edit) => {
    expect(planRoles(run, gate, changed(edit))).toBeUndefined()
  })
})

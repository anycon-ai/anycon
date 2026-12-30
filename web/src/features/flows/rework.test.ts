import { describe, expect, it } from 'vitest'
import type { Flow, FlowRunRole } from '@/protocol'
import { builtinFlow, flowRun, mockAgent } from '@/test/factories'
import { mirroredAgent } from '@/test/fakeMirrorDaemon'
import { reworkPrefill } from './rework'

const flow = (over: Partial<Flow> = {}): Flow =>
  builtinFlow({ id: 'mine', roles: { build: {}, review: { differ_from: 'build' } }, body: [], bounds: { max_dispatches: 74, max_parallel: 1 }, ...over })
const used = (agent: string, model?: string | null): FlowRunRole => ({ agent, model, mode: 'auto', no_push: true })
const detail = (roles: Record<string, FlowRunRole> = { build: used('alpha', 'fast'), review: used('beta') }, snapshot = flow()) => ({
  run: flowRun({ flow_id: 'mine', roles, limits: { max_dispatches: 14 } }),
  flow: snapshot,
})
const ready = [mockAgent({ id: 'alpha', models: [{ id: 'fast', label: 'Fast' }] }), mockAgent({ id: 'beta' })]

describe('what a rework prefills from the previous run', () => {
  it('takes the agents, models and dispatch limit of the run of the same flow', () => {
    expect(reworkPrefill(detail(), flow(), 'mine', ready)).toEqual({
      roles: { build: { agent: 'alpha', model: 'fast' }, review: { agent: 'beta', model: '' } },
      maxDispatches: 14,
      notice: 'all',
    })
  })

  it('has nothing for another flow', () => {
    expect(reworkPrefill(detail(), flow({ id: 'other' }), 'other', ready)).toBeUndefined()
  })

  it.each([
    ['agent', { agent: 'beta' }],
    ['model', { model: 'slow' }],
    ['differ_from', { differ_from: 'review' }],
  ])('leaves out a role whose %s was edited since the run', (_, edit) => {
    const got = reworkPrefill(detail(), flow({ roles: { build: edit, review: { differ_from: 'build' } } }), 'mine', ready)
    expect(Object.keys(got!.roles)).toEqual(['review'])
    expect(got!.notice).toBe('some')
  })

  it('treats null and missing in a role definition as equal, and leaves out a role that is new', () => {
    const got = reworkPrefill(detail(), flow({ roles: { build: { agent: null, model: null }, review: { differ_from: 'build' }, extra: {} } }), 'mine', ready)
    expect(Object.keys(got!.roles)).toEqual(['build', 'review'])
    expect(got!.notice).toBe('some')
  })

  it('keeps the edited dispatch bound, and says only what was filled in', () => {
    const edited = flow({ bounds: { max_dispatches: 30, max_parallel: 1 } })
    const got = reworkPrefill(detail(), edited, 'mine', ready)
    expect(got!.maxDispatches).toBeUndefined()
    expect(got!.notice).toBe('roles')
    const roles = flow({ roles: { build: { model: 'x' }, review: { model: 'y' } } })
    expect(reworkPrefill(detail(), roles, 'mine', ready)!.notice).toBe('limit')
    expect(reworkPrefill(detail(), { ...roles, bounds: edited.bounds }, 'mine', ready)!.notice).toBeUndefined()
  })

  it('names an agent that is not ready now', () => {
    const got = reworkPrefill(detail(), flow(), 'mine', [ready[1]!])
    expect(got!.roles.build).toEqual({ model: '', missingAgent: 'alpha' })
    expect(got!.notice).toBe('some')
  })

  it('drops a model the agent no longer offers, unless it takes any model', () => {
    const run = detail({ build: used('alpha', 'gone'), review: used('beta') })
    const got = reworkPrefill(run, flow(), 'mine', ready)
    expect(got!.roles.build).toEqual({ agent: 'alpha', model: '', missingModel: 'gone' })
    expect(got!.notice).toBe('some')
    const custom = [mockAgent({ id: 'alpha', allow_custom_model: true }), ready[1]!]
    expect(reworkPrefill(run, flow(), 'mine', custom)!.roles.build).toEqual({ agent: 'alpha', model: 'gone' })
  })

  it('takes the agent’s default model when the run had none, over the model of the definition', () => {
    const defined = flow({ roles: { build: { model: 'fast' } } })
    const got = reworkPrefill(detail({ build: used('alpha', null) }, defined), defined, 'mine', ready)
    expect(got!.roles.build).toEqual({ agent: 'alpha', model: '' })
  })

  it('finds a mirrored agent by its id', () => {
    const got = reworkPrefill(detail({ build: used('claude@m1'), review: used('beta') }), flow(), 'mine', [...ready, mirroredAgent({ id: 'claude@m1' })])
    expect(got!.roles.build).toEqual({ agent: 'claude@m1', model: '' })
  })
})

// 返工请求的状态机（spec/web.md § 17.3）：每一步转移。
import { describe, expect, it } from 'vitest'
import { EDITING, reworkReducer, type ReworkEvent, type ReworkPhase, type SentRework } from './reworkDialog'

const request = (id: string): SentRework => ({
  flowName: 'Plan, build, review',
  params: { todo_id: 't1', flow_id: 'f', project: 'p', roles: {}, run_id: id, rework: { run_id: 'r1', sha: 'c'.repeat(40), note: 'x' } },
})
const run = (...events: ReworkEvent[]): ReworkPhase => events.reduce(reworkReducer, EDITING)

const send: ReworkEvent = { type: 'send', request: request('own') }
const lost: ReworkEvent = { type: 'lost', message: 'timeout' }
const resend: ReworkEvent = { type: 'resend' }
const accepted: ReworkEvent = { type: 'accepted' }
const refused: ReworkEvent = { type: 'refused', message: 'no' }
const runs = (...ids: string[]): ReworkEvent => ({ type: 'runs', ids })

describe('the first request', () => {
  it('accepted: succeeded, without ever freezing', () => {
    expect(run(send).kind).toBe('sending')
    expect(run(send, accepted)).toMatchObject({ kind: 'succeeded', frozen: false })
  })

  it('refused: the form stays editable and the next send carries its own run_id', () => {
    expect(run(send, refused)).toEqual(EDITING)
    expect(run(send, refused, { type: 'send', request: request('second') })).toMatchObject({ kind: 'sending', request: { params: { run_id: 'second' } } })
  })

  it('refused with “moved”: nothing more can be sent', () => {
    const moved = run(send, { type: 'refused', message: 'moved', moved: { reviewed: 'old', head: 'new' } })
    expect(moved).toEqual({ kind: 'moved', reviewed: 'old', head: 'new' })
    expect(reworkReducer(moved, send)).toBe(moved)
  })

  it('lost: unknown, holding what was sent; a new send is not possible', () => {
    const unknown = run(send, lost)
    expect(unknown).toMatchObject({ kind: 'unknown', resending: false, error: 'timeout', request: { params: { run_id: 'own' } } })
    expect(reworkReducer(unknown, { type: 'send', request: request('second') })).toBe(unknown)
  })

  it('runs seen while it is in flight do not decide anything: the reply does', () => {
    expect(run(send, runs('own')).kind).toBe('sending')
  })
})

describe('unknown', () => {
  it.each([
    ['running', ['own']],
    ['finished, with a later one already there', ['own', 'later']],
  ])('its own run appears (%s): succeeded, and nothing can be sent any more', (_name, ids) => {
    const done = run(send, lost, runs(...ids))
    expect(done).toMatchObject({ kind: 'succeeded', frozen: true })
    for (const event of [send, resend, lost, refused, runs('other')]) expect(reworkReducer(done, event)).toBe(done)
  })

  it('another run appears: changed, nothing can be sent', () => {
    const changed = run(send, lost, runs('other'))
    expect(changed.kind).toBe('changed')
    for (const event of [send, resend, accepted, refused, lost]) expect(reworkReducer(changed, event)).toBe(changed)
    // 之后节点上还是看到了自己那次
    expect(reworkReducer(changed, runs('other', 'own')).kind).toBe('succeeded')
  })

  it('resend: the same request, and only one at a time', () => {
    const again = run(send, lost, resend)
    expect(again).toMatchObject({ kind: 'unknown', resending: true, error: null, request: { params: { run_id: 'own' } } })
    expect(reworkReducer(again, resend)).toBe(again)
  })

  it('resend accepted: succeeded', () => {
    expect(run(send, lost, resend, accepted)).toMatchObject({ kind: 'succeeded', frozen: true })
  })

  it('resend refused: closed for good', () => {
    const closed = run(send, lost, resend, refused)
    expect(closed).toMatchObject({ kind: 'refused', error: 'no' })
    for (const event of [send, resend, accepted, lost, runs('other'), runs('own')]) expect(reworkReducer(closed, event)).toBe(closed)
  })

  it('resend refused with “moved”: keeps the original request and still recognizes its run', () => {
    const moved = { reviewed: 'old', head: 'new' }
    const changed = run(send, lost, resend, { ...refused, moved })
    expect(changed).toEqual({ kind: 'changed', request: send.request, moved })
    expect(reworkReducer(changed, resend)).toBe(changed)
    expect(reworkReducer(changed, runs('own'))).toMatchObject({ kind: 'succeeded', frozen: true })
  })

  it('resend lost again: still unknown', () => {
    expect(run(send, lost, resend, lost)).toMatchObject({ kind: 'unknown', resending: false })
  })

  it('another run seen while the resend is in flight waits for the reply', () => {
    expect(run(send, lost, resend, runs('other'))).toMatchObject({ kind: 'unknown', resending: true })
    expect(run(send, lost, resend, runs('own')).kind).toBe('succeeded')
  })
})

import { describe, expect, it } from 'vitest'
import type { Flow, FlowExec } from '@/protocol'
import { builtinFlow, flowExec, gitStatus } from '@/test/factories'
import { checkRows, coverage } from './checks'

const sha = 'b'.repeat(40)
const flow = (body: Flow['body']) => builtinFlow({ id: 'custom', body })
const test = flow([{ kind: 'check', id: 'c', name: 'test' }])
const exec = (over: Partial<FlowExec> = {}) => flowExec({ node: 'c', status: 'ok', input_sha: sha, outputs: { result: 'pass', output: '' }, ...over })
const only = (execs: FlowExec[]) => checkRows(test, execs)[0]!
const clean = { git: gitStatus({ head_sha: sha }) }

describe('coverage', () => {
  it('a pass on the current, clean commit covers it', () => {
    expect(coverage(only([exec()]), clean)).toEqual({ state: 'covers' })
  })

  it('HEAD moved', () => {
    expect(coverage(only([exec()]), { git: gitStatus({ head_sha: 'c'.repeat(40) }) })).toEqual({ state: 'changed', commit: true, uncommitted: false })
  })

  it.each([{ uncommitted: 2 }, { conflicts: 1 }, { merging: true }])('the worktree is dirty (%o)', (dirty) => {
    expect(coverage(only([exec()]), { git: gitStatus({ head_sha: sha, ...dirty }) })).toEqual({ state: 'changed', commit: false, uncommitted: true })
  })

  it('cannot be confirmed without the git status, on a lane, without a commit or without a result', () => {
    expect(coverage(only([exec()]), { unavailable: 'offline' })).toEqual({ state: 'unconfirmed', reason: 'offline' })
    expect(coverage(only([exec({ lane: 1 })]), clean)).toEqual({ state: 'unconfirmed', reason: 'lane' })
    expect(coverage(only([exec({ input_sha: null })]), clean)).toEqual({ state: 'unconfirmed', reason: 'noSha' })
    expect(coverage(only([exec({ status: 'failed', outputs: undefined })]), clean)).toEqual({ state: 'unconfirmed', reason: 'noResult' })
    expect(coverage(only([exec()]), { git: gitStatus({ head_sha: '' }) })).toEqual({ state: 'unconfirmed', reason: 'unreadable' })
  })

  it('a check step with no finished execution did not run', () => {
    expect(coverage(only([exec({ status: 'running', outputs: undefined })]), clean)).toEqual({ state: 'notRun' })
    expect(coverage(only([]), clean)).toEqual({ state: 'notRun' })
  })
})

describe('checkRows', () => {
  const fail = { result: 'fail', output: '' }

  it('takes the latest execution and counts the earlier ones that did not pass', () => {
    const row = only([exec({ seq: 3 }), exec({ seq: 1, outputs: fail }), exec({ seq: 2, outputs: fail })])
    expect(row.result).toBe('pass')
    expect(row.exec?.seq).toBe(3)
    expect(row.failedBefore).toBe(2)
  })

  it('one row per parallel item, across loop rounds that open new lanes', () => {
    const parallel = flow([{ kind: 'loop', id: 'l', max: 2, until: { all: [] }, body: [{ kind: 'map', id: 'm', max: 2, parallel: 2, over: { step: 'p', field: 'x' }, body: [{ kind: 'check', id: 'c', name: 'test' }] }] }])
    const at = (round: number, item: number) => [{ node: 'l', index: round }, { node: 'm', index: item }]
    const list = checkRows(parallel, [
      exec({ seq: 1, lane: 1, at: at(1, 1), outputs: fail }),
      exec({ seq: 2, lane: 2, at: at(1, 2) }),
      exec({ seq: 3, lane: 3, at: at(2, 1) }),
      exec({ seq: 4, lane: 4, at: at(2, 2) }),
    ])
    expect(list.map((r) => [r.items, r.result, r.failedBefore, r.lane])).toEqual([
      [[1], 'pass', 1, true],
      [[2], 'pass', 0, true],
    ])
  })

  const map = (parallel: number): Flow['body'][number] => ({ kind: 'map', id: 'm', max: 3, parallel, over: { step: 'p', field: 'x' }, body: [{ kind: 'check', id: 'c', name: 'test' }] })
  const item = (index: number) => [{ node: 'm', index }]
  const loop = (body: Flow['body']) => flow([{ kind: 'loop', id: 'l', max: 2, until: { all: [] }, body }])
  const at = (round: number, index: number) => [{ node: 'l', index: round }, ...item(index)]

  it('a serial map is one row: an earlier item’s failure is not the shown item failing before', () => {
    const list = checkRows(flow([map(1)]), [exec({ seq: 1, at: item(1), outputs: fail }), exec({ seq: 2, at: item(2) })])
    expect(list.map((r) => [r.result, r.failedBefore, r.othersFailed, r.items])).toEqual([['pass', 0, 1, []]])
  })

  it('loop rounds of the same item count together, and an item that passed later is not counted', () => {
    const row = checkRows(loop([map(1)]), [
      exec({ seq: 1, at: at(1, 1), outputs: fail }),
      exec({ seq: 2, at: at(1, 2), outputs: fail }),
      exec({ seq: 3, at: at(2, 1) }),
      exec({ seq: 4, at: at(2, 2) }),
    ])[0]!
    expect([row.result, row.failedBefore, row.othersFailed]).toEqual(['pass', 1, 0])
  })

  it('drops the items the latest loop round no longer has', () => {
    const parallel = checkRows(loop([map(2)]), [exec({ seq: 1, lane: 1, at: at(1, 1) }), exec({ seq: 2, lane: 2, at: at(1, 2), outputs: fail }), exec({ seq: 3, lane: 3, at: at(2, 1) })])
    expect(parallel.map((r) => r.items)).toEqual([[1]])
    const serial = checkRows(loop([map(1)]), [exec({ seq: 1, at: at(1, 1) }), exec({ seq: 2, at: at(1, 2), outputs: fail }), exec({ seq: 3, at: at(2, 1) })])
    expect(serial.map((r) => r.othersFailed)).toEqual([0])
  })

  it('a round that never entered the map keeps the earlier results', () => {
    const list = checkRows(loop([map(2), { kind: 'agent', id: 'fix', role: 'planner', prompt: 'Fix' }]), [exec({ seq: 1, lane: 1, at: at(1, 1) }), exec({ seq: 2, node: 'fix', at: [{ node: 'l', index: 2 }] })])
    expect(list.map((r) => r.items)).toEqual([[1]])
  })

  it('a serial map inside a parallel branch does not split the lane into one row per item', () => {
    const list = checkRows(flow([{ kind: 'parallel', id: 'p', branches: [{ body: [map(1)] }, { body: [] }] }]), [exec({ seq: 1, lane: 1, at: item(1), outputs: fail }), exec({ seq: 2, lane: 1, at: item(2) })])
    expect(list.map((r) => [r.lane, r.items, r.result, r.othersFailed])).toEqual([[true, [], 'pass', 1]])
  })

  it('a definition without check steps has no rows', () => {
    expect(checkRows(builtinFlow(), [exec()])).toEqual([])
  })
})

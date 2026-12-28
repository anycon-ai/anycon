// 验收的是哪一次交付（spec/web.md § 4.11）：按「经过」的 `seq`，不看时间戳。
import { describe, expect, it } from 'vitest'
import type { TodoEvent } from '@/protocol'
import { MAX_OLDER_PAGES, selectDelivery } from './delivery'
import { mergeEvents } from './history'
import { putRunDetail, resetRunDetails, useRunDetails } from './runDetails'

const result = (seq: number, ts_ms = seq * 1000): TodoEvent => ({ seq, ts_ms, kind: 'result', session_id: 's1', turn: 1, text: 'done', truncated: false }) as TodoEvent
const flow = (seq: number, run_id: string, outcome: 'done' | 'cancelled' = 'done', ts_ms = seq * 1000): TodoEvent => ({ seq, ts_ms, kind: 'flow_finished', run_id, outcome, dispatches: 1 }) as TodoEvent

const history = (events: TodoEvent[], over: object = {}) => ({ events: mergeEvents([], events), loaded: true, loading: false, hasMore: false, failed: false, olderPages: 0, fresh: true, ...over })
const select = (events: TodoEvent[], over: object = {}) => selectDelivery({ hasRuns: true, supportsFlow: true, history: history(events, over) })

describe('which delivery is reviewed', () => {
  it('takes the newer of an ordinary result and a finished run', () => {
    expect(select([result(1), flow(2, 'r1')])).toEqual({ kind: 'flow', runId: 'r1' })
    expect(select([flow(1, 'r1'), result(2)])).toEqual({ kind: 'ordinary' })
  })

  it('orders by seq when the timestamps are equal or disagree', () => {
    expect(select([result(1, 5000), flow(2, 'r1', 'done', 5000)])).toEqual({ kind: 'flow', runId: 'r1' })
    expect(select([flow(1, 'r1', 'done', 9000), result(2, 1000)])).toEqual({ kind: 'ordinary' })
  })

  it('a result recorded in a run session after the flow ended is still that run’s delivery, with the result', () => {
    const later = { ...result(3), run_id: 'r1' } as TodoEvent
    expect(select([result(1), flow(2, 'r1'), later])).toEqual({ kind: 'flow', runId: 'r1', followUp: later })
    // 之后的普通派发结果又换回普通交付
    expect(select([flow(2, 'r1'), later, result(4)])).toEqual({ kind: 'ordinary' })
  })

  it('a later cancelled run does not replace the finished one', () => {
    expect(select([flow(1, 'r1'), flow(2, 'r2', 'cancelled')])).toEqual({ kind: 'flow', runId: 'r1' })
  })

  it('waits for a later page, and gives up after the page limit', () => {
    expect(select([flow(9, 'r2', 'cancelled')], { hasMore: true })).toEqual({ kind: 'pending' })
    expect(select([flow(9, 'r2', 'cancelled'), flow(1, 'r1')])).toEqual({ kind: 'flow', runId: 'r1' })
    expect(select([], { hasMore: true, olderPages: MAX_OLDER_PAGES })).toEqual({ kind: 'unknown' })
  })

  it('is pending before the history is loaded and unknown when loading it failed', () => {
    expect(select([], { loaded: false, fresh: false })).toEqual({ kind: 'pending' })
    expect(select([], { loading: true })).toEqual({ kind: 'pending' })
    expect(select([], { loaded: false, fresh: false, failed: true })).toEqual({ kind: 'unknown' })
  })

  it('does not decide from a history that was not re-read since the node became ready', () => {
    expect(select([result(1)], { fresh: false })).toEqual({ kind: 'pending' })
    expect(select([result(1)], { fresh: false, failed: true })).toEqual({ kind: 'unknown' })
  })

  it('falls back to the ordinary delivery when the whole history has no deciding event', () => {
    expect(select([])).toEqual({ kind: 'ordinary' })
  })

  it('leaves items without runs, or on nodes without flows, as ordinary whatever the history says', () => {
    const loading = history([flow(1, 'r1')], { loaded: false, fresh: false })
    expect(selectDelivery({ hasRuns: false, supportsFlow: true, history: loading })).toEqual({ kind: 'ordinary' })
    expect(selectDelivery({ hasRuns: true, supportsFlow: false, history: loading })).toEqual({ kind: 'ordinary' })
  })
})

describe('the cache of run details', () => {
  it('keeps the entry it has just written when more reads than the cap are in flight', () => {
    resetRunDetails()
    for (let i = 0; i < 250; i++) putRunDetail(`n:r${i}`, { loading: Symbol() })
    putRunDetail('n:r7', { failed: true })
    expect(useRunDetails.getState().byKey['n:r7']).toEqual({ failed: true })
    // 下一条读完时，先读完的才轮到被丢
    putRunDetail('n:r8', { failed: true })
    expect(useRunDetails.getState().byKey['n:r8']).toEqual({ failed: true })
    expect(useRunDetails.getState().byKey['n:r7']).toBeUndefined()
    resetRunDetails()
  })
})

import { describe, expect, it } from 'vitest'
import { planSteps, summarizeSteps, type StepInfo } from './steps'

const s = (kind: StepInfo['kind'] = 'shell', over: Partial<StepInfo> = {}): StepInfo => ({ kind, failed: false, running: false, ...over })
const done = { liveTail: false, all: false }

describe('planSteps', () => {
  it('collapses a finished run of 4 or more steps into one summary; 3 or fewer stay as rows', () => {
    expect(planSteps([s(), s(), s()], done)).toEqual([0, 1, 2].map((index) => ({ type: 'row', index })))
    expect(planSteps([s(), s(), s(), s()], done)).toEqual([{ type: 'summary', indices: [0, 1, 2, 3] }])
  })

  it('anything that is not a step splits the run', () => {
    const rows = [s(), s(), undefined, s(), s(), s(), s(), undefined, s()]
    expect(planSteps(rows, done)).toEqual([
      { type: 'row', index: 0 },
      { type: 'row', index: 1 },
      { type: 'row', index: 2 },
      { type: 'summary', indices: [3, 4, 5, 6] },
      { type: 'row', index: 7 },
      { type: 'row', index: 8 },
    ])
  })

  it('a finished run folds its failed steps too (the summary counts them)', () => {
    expect(planSteps([s(), s('shell', { failed: true }), s(), s()], done)).toEqual([{ type: 'summary', indices: [0, 1, 2, 3] }])
  })

  it('the run still going at the end of a live turn shows only its latest 3 steps', () => {
    const live = { liveTail: true, all: false }
    expect(planSteps([s(), s(), s(), s(), s('shell', { running: true })], live)).toEqual([{ type: 'live', hidden: [0, 1], shown: [2, 3, 4] }])
    // 3 步以内什么都不收
    expect(planSteps([s(), s(), s('shell', { running: true })], live)).toEqual([0, 1, 2].map((index) => ({ type: 'row', index })))
    // 前面已经结束的一段照样收成摘要
    expect(planSteps([s(), s(), s(), s(), undefined, s()], live)).toEqual([{ type: 'summary', indices: [0, 1, 2, 3] }, { type: 'row', index: 4 }, { type: 'row', index: 5 }])
  })

  it('never folds a running or failed step of the live run', () => {
    const rows = [s(), s('shell', { failed: true }), s('subagent', { running: true }), s(), s(), s(), s()]
    expect(planSteps(rows, { liveTail: true, all: false })).toEqual([{ type: 'live', hidden: [0, 3], shown: [1, 2, 4, 5, 6] }])
  })

  it('“show all” groups nothing', () => {
    const rows = [s(), s(), s(), s(), s(), s()]
    expect(planSteps(rows, { liveTail: false, all: true }).every((p) => p.type === 'row')).toBe(true)
    expect(planSteps(rows, { liveTail: true, all: true }).every((p) => p.type === 'row')).toBe(true)
  })
})

describe('summarizeSteps', () => {
  it('lists the kinds that occur, most frequent first, and counts failures and running steps', () => {
    const sum = summarizeSteps([s('file_read'), s('search'), s('file_read'), s('shell', { failed: true }), s('mcp'), s('other'), s('file_read'), s('thinking', { running: true })])
    expect(sum).toEqual({
      total: 8,
      parts: [
        { kind: 'read', count: 3 },
        { kind: 'other', count: 2 },
        { kind: 'search', count: 1 },
        { kind: 'run', count: 1 },
        { kind: 'thinking', count: 1 },
      ],
      failed: 1,
      running: true,
    })
  })
})

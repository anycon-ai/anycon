// 单独配额的输入：空是用默认值（null），1–10000 的整数，别的都不收。
import { describe, expect, it } from 'vitest'
import { inputsToOverride, overrideToInputs, parseLimit } from './quota'

describe('parseLimit', () => {
  it('empty (or blank) means the hub default', () => {
    expect(parseLimit('')).toBeNull()
    expect(parseLimit('  ')).toBeNull()
  })

  it('takes whole numbers from 1 to 10000', () => {
    expect(parseLimit('1')).toBe(1)
    expect(parseLimit(' 250 ')).toBe(250)
    expect(parseLimit('10000')).toBe(10_000)
  })

  it('refuses zero, too large, negative, fractions and anything else', () => {
    for (const bad of ['0', '10001', '-1', '2.5', '1e3', '12a', 'ten']) expect(parseLimit(bad)).toBeUndefined()
  })
})

describe('inputsToOverride / overrideToInputs', () => {
  it('round-trips, with empty fields sent as null', () => {
    const o = { devices: 50, daemons: null, connections: 20, daily_pairings: null }
    expect(overrideToInputs(o)).toEqual({ devices: '50', daemons: '', connections: '20', daily_pairings: '' })
    expect(inputsToOverride(overrideToInputs(o))).toEqual(o)
  })

  it('one invalid field makes the whole form invalid', () => {
    expect(inputsToOverride({ devices: '50', daemons: '0', connections: '', daily_pairings: '' })).toBeNull()
  })
})

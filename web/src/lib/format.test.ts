import { describe, expect, it, vi } from 'vitest'
import { compactNumber, formatCost, formatDateTime, formatRelative, formatRelativeCompact } from './format'

describe('compactNumber', () => {
  it('writes token counts with k / M', () => {
    expect(compactNumber(999)).toBe('999')
    expect(compactNumber(1_234)).toBe('1.2k')
    expect(compactNumber(2_000)).toBe('2k')
    expect(compactNumber(14_230)).toBe('14k')
    expect(compactNumber(200_000)).toBe('200k')
    expect(compactNumber(2_500_000)).toBe('2.5M')
  })

  it('a value that rounds up to 1000k is written as 1M', () => {
    expect(compactNumber(999_999)).toBe('1M')
  })
})

describe('formatCost', () => {
  it('English: the same as before, with thousands separators', () => {
    expect(formatCost(0, 'en')).toBe('$0')
    expect(formatCost(0.004, 'en')).toBe('<$0.01')
    expect(formatCost(0.42, 'en')).toBe('$0.42')
    expect(formatCost(0.3, 'en')).toBe('$0.30')
    expect(formatCost(1234.5, 'en')).toBe('$1,234.50')
  })

  it('Chinese: a plain $ too, not the locale default US$', () => {
    expect(formatCost(0, 'zh')).toBe('$0')
    expect(formatCost(0.004, 'zh')).toBe('<$0.01')
    expect(formatCost(0.42, 'zh')).toBe('$0.42')
    expect(formatCost(863.72, 'zh')).toBe('$863.72')
  })

  it('without a language it follows the UI language', () => {
    expect(formatCost(0.42)).toBe('$0.42')
  })
})

describe('formatRelative', () => {
  const now = Date.UTC(2030, 0, 10, 12)

  it('uses the language it is given', () => {
    expect(formatRelative(now - 5 * 60_000, 'en', now)).toBe('5 min. ago')
    expect(formatRelative(now - 2 * 86_400_000, 'zh', now)).toBe('前天')
    expect(formatRelative(now, 'en', now)).toBe('now')
  })

  it('builds one formatter per language, not one per call', () => {
    const spy = vi.spyOn(Intl, 'RelativeTimeFormat')
    for (let i = 0; i < 5; i++) formatRelative(now - i * 60_000, 'en-GB', now)
    expect(spy.mock.calls.length).toBeLessThanOrEqual(1)
    spy.mockRestore()
  })

  it('older than 30 days: the date', () => {
    expect(formatRelative(Date.UTC(2029, 0, 1, 12), 'en', now)).toBe(new Date(Date.UTC(2029, 0, 1, 12)).toLocaleDateString('en'))
  })
})

describe('formatDateTime', () => {
  it('matches toLocaleString with the same options', () => {
    const ts = Date.UTC(2030, 0, 7, 9, 0)
    expect(formatDateTime(ts, 'en')).toBe(new Date(ts).toLocaleString('en', { dateStyle: 'medium', timeStyle: 'short' }))
    expect(formatDateTime(ts, 'zh')).toBe(new Date(ts).toLocaleString('zh', { dateStyle: 'medium', timeStyle: 'short' }))
  })

  it('an out-of-range time does not throw', () => {
    expect(formatDateTime(Number.NaN, 'en')).toBe('Invalid Date')
  })
})

describe('formatRelativeCompact', () => {
  // 本地时间 2026-12-16 10:00
  const now = new Date(2026, 11, 16, 10, 0, 0).getTime()
  const ago = (ms: number) => now - ms
  const MIN = 60_000
  const HOUR = 60 * MIN
  const DAY = 24 * HOUR

  it('English: now, minutes, hours, 1d, days, then a short date', () => {
    expect(formatRelativeCompact(ago(20_000), 'en', now)).toBe('now')
    expect(formatRelativeCompact(ago(5 * MIN), 'en', now)).toBe('5m')
    expect(formatRelativeCompact(ago(3 * HOUR + 10 * MIN), 'en', now)).toBe('3h')
    expect(formatRelativeCompact(ago(30 * HOUR), 'en', now)).toBe('1d')
    expect(formatRelativeCompact(ago(4 * DAY), 'en', now)).toBe('4d')
    expect(formatRelativeCompact(new Date(2026, 11, 3, 9, 0).getTime(), 'en', now)).toBe('Dec 3')
  })

  it('Chinese: 刚刚, 分, 时, 昨天, 天, then month/day', () => {
    expect(formatRelativeCompact(ago(20_000), 'zh', now)).toBe('刚刚')
    expect(formatRelativeCompact(ago(5 * MIN), 'zh', now)).toBe('5 分')
    expect(formatRelativeCompact(ago(3 * HOUR), 'zh', now)).toBe('3 时')
    expect(formatRelativeCompact(ago(30 * HOUR), 'zh', now)).toBe('昨天')
    expect(formatRelativeCompact(ago(4 * DAY), 'zh', now)).toBe('4 天')
    expect(formatRelativeCompact(new Date(2026, 11, 3, 9, 0).getTime(), 'zh', now)).toBe('12/3')
  })

  it('across midnight it counts elapsed time, not calendar days', () => {
    const justAfterMidnight = new Date(2026, 11, 16, 0, 10).getTime()
    const beforeMidnight = new Date(2026, 11, 15, 23, 50).getTime()
    expect(formatRelativeCompact(beforeMidnight, 'en', justAfterMidnight)).toBe('20m')
    expect(formatRelativeCompact(beforeMidnight, 'zh', justAfterMidnight)).toBe('20 分')
  })

  it('across the new year: recent days stay relative; older dates carry the year', () => {
    const newYear = new Date(2027, 0, 2, 9, 0).getTime()
    expect(formatRelativeCompact(new Date(2026, 11, 30, 9, 0).getTime(), 'en', newYear)).toBe('3d')
    expect(formatRelativeCompact(new Date(2026, 10, 1, 9, 0).getTime(), 'en', newYear)).toBe('Nov 1, 2026')
    expect(formatRelativeCompact(new Date(2026, 10, 1, 9, 0).getTime(), 'zh', newYear)).toBe('2026/11/1')
  })

  it('a timestamp in the future (clock skew) reads as now', () => {
    expect(formatRelativeCompact(now + 5 * MIN, 'en', now)).toBe('now')
  })
})

import { describe, expect, it, vi } from 'vitest'
import { compactNumber, formatCost, formatDateTime, formatRelative } from './format'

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

import { act, renderHook } from '@testing-library/react'
import { afterEach, describe, expect, it } from 'vitest'
import { formatTitle, setPageTitle, setTitleCount, usePageTitle, useTitleOverride } from './pageTitle'

afterEach(() => {
  setTitleCount(0)
  setPageTitle(null)
})

describe('formatTitle', () => {
  it('puts the page before the app name and the count in front', () => {
    expect(formatTitle(null, 0)).toBe('Anycon')
    expect(formatTitle('Inbox', 0)).toBe('Inbox – Anycon')
    expect(formatTitle('Inbox', 2)).toBe('(2) Inbox – Anycon')
    expect(formatTitle(null, 5)).toBe('(5) Anycon')
  })
})

describe('setTitleCount / setPageTitle', () => {
  it('keep the count when the page changes and the page when the count changes', () => {
    setPageTitle('To-dos')
    setTitleCount(1)
    expect(document.title).toBe('(1) To-dos – Anycon')
    setPageTitle('Inbox')
    expect(document.title).toBe('(1) Inbox – Anycon')
    setTitleCount(0)
    expect(document.title).toBe('Inbox – Anycon')
  })
})

describe('usePageTitle', () => {
  it('the last mounted page wins; unmounting one only removes its own name', () => {
    const watch = renderHook(() => useTitleOverride())
    const a = renderHook(() => usePageTitle('A'))
    const b = renderHook(() => usePageTitle('B'))
    expect(watch.result.current).toBe('B')
    act(() => a.unmount())
    expect(watch.result.current).toBe('B')
    act(() => b.unmount())
    expect(watch.result.current).toBeUndefined()
  })

  it('an empty name does not override', () => {
    const watch = renderHook(() => useTitleOverride())
    const h = renderHook(() => usePageTitle(''))
    expect(watch.result.current).toBeUndefined()
    h.unmount()
  })
})

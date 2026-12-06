import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TOAST_MS, useUi } from './ui'

describe('toast push', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    useUi.setState({ toasts: [] })
  })
  afterEach(() => {
    for (const t of useUi.getState().toasts) useUi.getState().dismiss(t.id)
    useUi.getState().setToastsPaused(false)
    vi.useRealTimers()
  })

  it('does not stack an identical toast: the repeat replaces it with a fresh id and a fresh timer', () => {
    const { push } = useUi.getState()
    push('error', 'boom')
    const id = useUi.getState().toasts[0]!.id
    vi.advanceTimersByTime(TOAST_MS.error - 1000)
    push('error', 'boom')
    expect(useUi.getState().toasts).toHaveLength(1)
    expect(useUi.getState().toasts[0]!.id).not.toBe(id)
    vi.advanceTimersByTime(TOAST_MS.error - 1000) // 原来的计时早该到了
    expect(useUi.getState().toasts).toHaveLength(1)
    vi.advanceTimersByTime(1000)
    expect(useUi.getState().toasts).toHaveLength(0)
  })

  it('keeps toasts that differ in kind or text, or that carry an action', () => {
    const { push } = useUi.getState()
    push('error', 'a')
    push('info', 'a')
    push('error', 'b')
    push('error', 'a', { label: 'Undo', run: () => {} })
    expect(useUi.getState().toasts).toHaveLength(4)
  })

  it('respects the paused timers: a repeated toast starts counting only after resume', () => {
    const ui = useUi.getState()
    ui.push('success', 'saved')
    ui.setToastsPaused(true)
    ui.push('success', 'saved')
    expect(useUi.getState().toasts).toHaveLength(1)
    vi.advanceTimersByTime(60_000)
    expect(useUi.getState().toasts).toHaveLength(1)
    ui.setToastsPaused(false)
    vi.advanceTimersByTime(TOAST_MS.plain)
    expect(useUi.getState().toasts).toHaveLength(0)
  })
})

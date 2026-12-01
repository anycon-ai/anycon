// 连接图追真实的配对进度：每一步至少停留一会儿，不跳步；减弱动效时直接显示真实阶段。
import { act, renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PairPhase } from '@/features/pairing/usePairing'
import { DWELL } from './diagram'
import { usePairView } from './usePairView'

const realMatchMedia = window.matchMedia

function reduceMotion(on: boolean): void {
  window.matchMedia = ((query: string) => ({
    matches: on && query.includes('prefers-reduced-motion'),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia
}

beforeEach(() => {
  vi.useFakeTimers()
})

afterEach(() => {
  vi.useRealTimers()
  window.matchMedia = realMatchMedia
})

describe('usePairView', () => {
  it('walks through every phase with a minimum dwell even when pairing finishes at once', () => {
    reduceMotion(false)
    const { result, rerender } = renderHook(({ phase }: { phase: PairPhase }) => usePairView(phase), { initialProps: { phase: 'idle' as PairPhase } })
    expect(result.current).toBe('idle')
    rerender({ phase: 'done' })
    const seen: string[] = []
    for (let i = 0; i < 8; i++) {
      act(() => void vi.advanceTimersToNextTimer())
      if (seen.at(-1) !== result.current) seen.push(result.current)
    }
    expect(seen).toEqual(['connecting', 'deriving', 'matching', 'handshaking', 'confirming', 'done'])
  })

  it('does not leave a phase before its dwell is over', () => {
    reduceMotion(false)
    const { result, rerender } = renderHook(({ phase }: { phase: PairPhase }) => usePairView(phase), { initialProps: { phase: 'connecting' as PairPhase } })
    rerender({ phase: 'done' })
    act(() => void vi.advanceTimersByTime(DWELL.connecting - 10))
    expect(result.current).toBe('connecting')
    act(() => void vi.advanceTimersByTime(20))
    expect(result.current).toBe('deriving')
  })

  it('shows a failure right away', () => {
    reduceMotion(false)
    const { result, rerender } = renderHook(({ phase }: { phase: PairPhase }) => usePairView(phase), { initialProps: { phase: 'handshaking' as PairPhase } })
    rerender({ phase: 'error' })
    act(() => void vi.advanceTimersByTime(0))
    expect(result.current).toBe('error')
  })

  it('follows the real phase directly when the system asks for reduced motion', () => {
    reduceMotion(true)
    const { result, rerender } = renderHook(({ phase }: { phase: PairPhase }) => usePairView(phase), { initialProps: { phase: 'idle' as PairPhase } })
    rerender({ phase: 'done' })
    expect(result.current).toBe('done')
  })
})

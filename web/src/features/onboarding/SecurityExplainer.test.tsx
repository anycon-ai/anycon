// 「它是怎么保证安全的？」：自动播一遍五幕、停在最后一幕不循环；点字幕停在那一幕；重播从头来；减弱动效时直接是最后一幕。
import { act, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { SCENES } from './diagram'
import { SCENE_MS, SecurityExplainer } from './SecurityExplainer'

const realMatchMedia = window.matchMedia

function reduceMotion(on: boolean): void {
  window.matchMedia = ((query: string) => ({
    matches: on ? query.includes('prefers-reduced-motion') : /min-width/.test(query),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia
}

afterEach(() => {
  vi.useRealTimers()
  window.matchMedia = realMatchMedia
})

const view = (): string | null => screen.getByTestId('connection-diagram').getAttribute('data-view')

function open(): void {
  fireEvent.click(screen.getByTestId('security-explainer-open'))
}

describe('SecurityExplainer', () => {
  it('plays the five scenes once and stops on the last one', () => {
    reduceMotion(false)
    vi.useFakeTimers()
    render(<SecurityExplainer />)
    open()
    const seen = [view()]
    for (const s of SCENES) {
      act(() => void vi.advanceTimersByTime(SCENE_MS[s]))
      if (seen.at(-1) !== view()) seen.push(view())
    }
    expect(seen).toEqual([...SCENES])
    act(() => void vi.advanceTimersByTime(60_000))
    expect(view()).toBe('use')
    expect(screen.getByTestId('security-scene-use')).toHaveAttribute('aria-current', 'step')
  })

  it('stays on a scene the user picks, and replays from the start', () => {
    reduceMotion(false)
    vi.useFakeTimers()
    render(<SecurityExplainer />)
    open()
    fireEvent.click(screen.getByTestId('security-scene-derive'))
    act(() => void vi.advanceTimersByTime(60_000))
    expect(view()).toBe('derive')
    fireEvent.click(screen.getByTestId('security-replay'))
    expect(view()).toBe('install')
    act(() => void vi.advanceTimersByTime(SCENE_MS.install))
    expect(view()).toBe('code')
  })

  it('shows the last scene without playing when the system asks for reduced motion', () => {
    reduceMotion(true)
    vi.useFakeTimers()
    render(<SecurityExplainer />)
    open()
    expect(view()).toBe('use')
    act(() => void vi.advanceTimersByTime(60_000))
    expect(view()).toBe('use')
    // 五句字幕照常都在
    for (const s of SCENES) expect(screen.getByTestId(`security-scene-${s}`)).toBeInTheDocument()
  })

  it('says plainly that the hub sees metadata and serves this page’s code (ADR-32)', () => {
    reduceMotion(false)
    render(<SecurityExplainer />)
    open()
    const dialog = screen.getByTestId('security-explainer')
    expect(dialog).toHaveTextContent(/metadata|元数据/)
    expect(dialog).toHaveTextContent(/served by the hub|由 hub 下发/)
    expect(dialog).not.toHaveTextContent(/never sees|永远看不到/)
  })
})

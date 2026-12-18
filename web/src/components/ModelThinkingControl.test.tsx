import { useState } from 'react'
import { act, fireEvent, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { Choice, SessionHistoryResult, SessionSetSettingsResult } from '@/protocol'
import { ev, mockAgent, summary } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useSessions } from '@/stores/sessions'
import { useSessionSettings } from '@/features/session/hooks'
import { catchUp, enqueueLive } from '@/features/session/actions'
import { resolveDefaults } from '@/features/settings/resolve'
import { ModelThinkingControl } from './ModelThinkingControl'

const choices: Choice[] = [
  { id: 'low', label: 'Low', description: 'Quick reasoning' },
  { id: 'medium', label: 'Medium', description: 'Balanced reasoning' },
  { id: 'high', label: '', description: 'Deep reasoning' },
]

function Harness({ levels = choices, pending = false, disabled = false, onPick = () => {} }: { levels?: Choice[]; pending?: boolean; disabled?: boolean; onPick?: (id: string | null) => void }) {
  const agent = mockAgent({ models: [{ id: 'only', label: 'Only', default: true, thinking: { options: levels, default: levels[0]!.id } }] })
  const [value, setValue] = useState(resolveDefaults(agent, []))
  return <ModelThinkingControl agent={agent} value={value} onChange={(next) => { setValue(next); onPick(next.thinking) }} stacked disabled={disabled} idPrefix="test" triggerClassName="" isPending={() => pending} titleFor={() => undefined} customs={[]} />
}

const sessionAgent = mockAgent({ models: [{ id: 'only', label: 'Only', default: true, thinking: { options: choices, default: 'low' } }] })

function AsyncSettingsHarness() {
  const settings = useSessions((s) => s.open.s1?.view.settings ?? s.list.s1?.settings)
  const { selection, onChange, pending } = useSessionSettings({ nodeId: 'n1', sessionId: 's1', agent: sessionAgent, running: false, baseSettings: settings, offline: false })
  if (!selection) return null
  return <ModelThinkingControl agent={sessionAgent} value={selection} onChange={onChange} stacked idPrefix="test" triggerClassName="" isPending={(field) => pending.has(field)} titleFor={() => undefined} customs={[]} />
}

const frames: FrameRequestCallback[] = []

function mountAsyncSettings() {
  vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => { frames.push(callback); return frames.length })
  const replies: Array<(value: SessionSetSettingsResult) => void> = []
  const rpc = new FakeRpc()
  rpc.handlers['session.set_settings'] = () => new Promise<SessionSetSettingsResult>((resolve) => replies.push(resolve))
  setRpc(rpc)
  const base = { model: 'only', thinking: 'low', mode: 'ask' }
  useSessions.setState({ list: { s1: { ...summary({ id: 's1', settings: base }), node_id: 'n1', cached_seq: 0 } }, open: {} })
  useSessions.getState().openStart('n1', 's1', [ev({ type: 'settings_changed', settings: base }, { session_id: 's1', seq: 1 })])
  let seq = 1
  const { container } = render(<AsyncSettingsHarness />)
  const mounts: Element[] = []
  const observer = new MutationObserver((records) => {
    for (const record of records) for (const node of record.addedNodes) {
      if (!(node instanceof Element)) continue
      if (node.matches('.thinking-max-burst')) mounts.push(node)
      mounts.push(...node.querySelectorAll('.thinking-max-burst'))
    }
  })
  observer.observe(container, { childList: true, subtree: true })
  const reply = async (index: number, thinking: string): Promise<void> => {
    await act(async () => {
      seq += 1
      enqueueLive(ev({ type: 'settings_changed', settings: { ...base, thinking } }, { session_id: 's1', seq }))
      replies[index]!({ settings: { ...base, thinking } })
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
  const frame = (): void => { act(() => { for (const callback of frames.splice(0)) callback(0) }) }
  const holdCatchUp = (): (() => Promise<void>) => {
    let finish!: (result: SessionHistoryResult) => void
    rpc.handlers['session.history'] = () => new Promise<SessionHistoryResult>((resolve) => { finish = resolve })
    let catching!: Promise<void>
    act(() => { catching = catchUp('n1', 's1') })
    return async () => { await act(async () => { finish({ events: [], has_more: false }); await catching }) }
  }
  return { container, rpc, mounts, observer, reply, frame, holdCatchUp }
}

afterEach(() => {
  useSessions.setState({ open: {} })
  for (const callback of frames.splice(0)) callback(0)
  setRpc(null)
})

describe('ThinkingSlider', () => {
  it('keeps two quick keyboard steps visible while settings replies are delayed, mounting the max burst once', async () => {
    const user = userEvent.setup()
    const { container, rpc, mounts, observer, reply, frame } = mountAsyncSettings()
    try {
      const thumb = screen.getByTestId('test-thinking-thumb')
      act(() => thumb.focus())
      await user.keyboard('{ArrowRight}')
      expect(thumb).toHaveAttribute('aria-valuenow', '1')
      expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('Medium')
      expect(screen.getByTestId('test-thinking-current')).not.toHaveClass('text-fg-subtle')
      await user.keyboard('{ArrowRight}')
      expect(thumb).toHaveAttribute('aria-valuenow', '2')
      expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('high')
      expect(rpc.calls).toHaveLength(1)
      expect(rpc.calls[0]?.params).toMatchObject({ settings: { thinking: 'medium' } })
      const burst = container.querySelector('.thinking-max-burst')
      expect(burst).not.toBeNull()
      await reply(0, 'medium')
      expect(rpc.calls).toHaveLength(2)
      expect(rpc.calls[1]?.params).toMatchObject({ settings: { thinking: 'high' } })
      expect(thumb).toHaveAttribute('aria-valuenow', '2')
      await reply(1, 'high')
      expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
      frame()
      expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
      expect(container.querySelector('.thinking-max-burst')).toBe(burst)
      expect(mounts).toEqual([burst])
    } finally {
      observer.disconnect()
    }
  })

  it.each([false, true])('keeps the max burst mounted through the reply and buffered event (catch-up=%s)', async (held) => {
    const { container, rpc, mounts, observer, reply, frame, holdCatchUp } = mountAsyncSettings()
    const finishCatchUp = held ? holdCatchUp() : undefined
    try {
      const root = screen.getByTestId('test-thinking-thumb').closest('[data-orientation="horizontal"][dir]')
      if (!(root instanceof HTMLElement)) throw new Error('Slider root missing')
      vi.spyOn(root, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 300, 30))
      vi.spyOn(root, 'hasPointerCapture').mockReturnValue(true)
      fireEvent.pointerDown(root, { button: 0, pointerId: 1, clientX: 299, clientY: 15 })
      const burst = container.querySelector('.thinking-max-burst')
      expect(burst).not.toBeNull()
      expect(rpc.calls.filter((call) => call.method === 'session.set_settings')).toHaveLength(0)
      fireEvent.pointerUp(root, { pointerId: 1, clientX: 299, clientY: 15 })
      expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
      expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('high')
      expect(container.querySelector('.thinking-max-burst')).toBe(burst)
      expect(rpc.calls.filter((call) => call.method === 'session.set_settings')).toHaveLength(1)
      await reply(0, 'high')
      expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('low')
      expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
      expect(container.querySelector('.thinking-max-burst')).toBe(burst)
      frame()
      if (held) {
        expect(useSessions.getState().open.s1?.held).toHaveLength(1)
        expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
        expect(container.querySelector('.thinking-max-burst')).toBe(burst)
        await finishCatchUp?.()
      }
      expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('high')
      expect(container.querySelector('.thinking-max-burst')).toBe(burst)
      expect(mounts).toEqual([burst])
    } finally {
      await finishCatchUp?.()
      observer.disconnect()
    }
  })

  it('shows only the title and current name for one level, with stable value and max attributes', () => {
    render(<Harness levels={[{ id: 'only', label: '' }]} />)
    expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'only')
    expect(screen.getByTestId('test-thinking-slider')).not.toHaveAttribute('data-max')
    expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('only')
    expect(screen.getByTestId('test-thinking-slider')).toHaveTextContent('Thinking')
    expect(screen.queryByRole('slider')).toBeNull()
  })

  it('updates the title and description with keyboard steps, using the id when the label is empty', async () => {
    const user = userEvent.setup()
    render(<Harness pending />)
    expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('Low')
    expect(screen.getByTestId('test-thinking-current')).toHaveClass('text-fg-subtle')
    act(() => screen.getByTestId('test-thinking-thumb').focus())
    await user.keyboard('{End}')
    expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('high')
    expect(screen.getByTestId('test-thinking-thumb')).toHaveAttribute('aria-valuetext', 'high')
    expect(screen.getByText('Deep reasoning')).toHaveClass('text-fg-muted')
  })

  it('previews a groove drag locally and commits only on release', () => {
    const onPick = vi.fn()
    render(<Harness onPick={onPick} />)
    const thumb = screen.getByTestId('test-thinking-thumb')
    const root = thumb.closest('[data-orientation="horizontal"][dir]')
    if (!(root instanceof HTMLElement)) throw new Error('Slider root missing')
    vi.spyOn(root, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 300, 30))
    // jsdom 的指针捕获不保存状态，Radix 用它判断拖动和松手是否属于当前滑块
    vi.spyOn(root, 'hasPointerCapture').mockReturnValue(true)
    fireEvent.pointerDown(root, { button: 0, pointerId: 1, clientX: 150, clientY: 15 })
    expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'medium')
    expect(screen.getByTestId('test-thinking-current')).toHaveTextContent('Medium')
    expect(onPick).not.toHaveBeenCalled()
    fireEvent.pointerMove(root, { pointerId: 1, clientX: 290, clientY: 15 })
    expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'high')
    expect(onPick).not.toHaveBeenCalled()
    fireEvent.pointerUp(root, { pointerId: 1, clientX: 290, clientY: 15 })
    expect(onPick).toHaveBeenCalledExactlyOnceWith('high')
  })

  it('maps a groove click by its proportion of the whole track near an endpoint', () => {
    const levels = Array.from({ length: 7 }, (_, index) => ({ id: `level-${index}`, label: String(index) }))
    const onPick = vi.fn()
    render(<Harness levels={levels} onPick={onPick} />)
    const root = screen.getByTestId('test-thinking-thumb').closest('[data-orientation="horizontal"][dir]')
    if (!(root instanceof HTMLElement)) throw new Error('Slider root missing')
    vi.spyOn(root, 'getBoundingClientRect').mockReturnValue(new DOMRect(0, 0, 300, 30))
    vi.spyOn(root, 'hasPointerCapture').mockReturnValue(true)
    // 30px / 300px × 6 = 0.6，Radix 四舍五入到第 1 档
    fireEvent.pointerDown(root, { button: 0, pointerId: 1, clientX: 30, clientY: 15 })
    expect(screen.getByTestId('test-thinking-slider')).toHaveAttribute('data-value', 'level-1')
    fireEvent.pointerUp(root, { pointerId: 1, clientX: 30, clientY: 15 })
    expect(onPick).toHaveBeenCalledExactlyOnceWith('level-1')
  })
})

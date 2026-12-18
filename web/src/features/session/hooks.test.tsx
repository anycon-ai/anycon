// useSessionSettings：在途更新立即显示，后续改动排队；成功衔接会话 store，失败恢复服务端值。
import { useLayoutEffect } from 'react'
import { act, renderHook, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { SessionHistoryResult, SessionSettings, SessionSetSettingsResult } from '@/protocol'
import { useHub } from '@/stores/hub'
import { useNodes } from '@/stores/nodes'
import { useSessions } from '@/stores/sessions'
import { useUi } from '@/stores/ui'
import { ev, mockAgent, nodeEntry, summary } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import type * as SessionActions from './actions'

const setSessionSettings = vi.fn()
vi.mock('./actions', () => ({ setSessionSettings: (...a: unknown[]) => setSessionSettings(...a) }))

import { useDeviceLabel, useSessionSettings } from './hooks'

const agent = mockAgent()

function deferred<T = void>() {
  let resolve!: (value: T) => void
  let reject!: (reason: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

function setup(baseSettings: SessionSettings = { model: 'mock-large', thinking: 'high', mode: 'ask' }) {
  return renderHook(
    (props: { running: boolean; offline: boolean; base: SessionSettings }) =>
      useSessionSettings({ nodeId: 'n1', sessionId: 's1', agent, running: props.running, baseSettings: props.base, offline: props.offline }),
    { initialProps: { running: false, offline: false, base: baseSettings } },
  )
}

const frames: FrameRequestCallback[] = []

async function setupLiveSettings(sessionAgent = agent, base: SessionSettings = { model: 'mock-large', thinking: 'high', mode: 'ask' }) {
  const actions = await vi.importActual<typeof SessionActions>('./actions')
  setSessionSettings.mockImplementation(actions.setSessionSettings)
  vi.spyOn(globalThis, 'requestAnimationFrame').mockImplementation((callback) => { frames.push(callback); return frames.length })
  const requests: ReturnType<typeof deferred<SessionSetSettingsResult>>[] = []
  const rpc = new FakeRpc()
  rpc.handlers['session.set_settings'] = () => {
    const request = deferred<SessionSetSettingsResult>()
    requests.push(request)
    return request.promise
  }
  setRpc(rpc)
  useSessions.setState({ list: { s1: { ...summary({ id: 's1', settings: base }), node_id: 'n1', cached_seq: 0 } }, open: {} })
  useSessions.getState().openStart('n1', 's1', [ev({ type: 'settings_changed', settings: base }, { session_id: 's1', seq: 1 })])
  let seq = 1
  const committed: Array<{ thinking: string | null; mode: string | null }> = []
  const hook = renderHook(() => {
    const settings = useSessions((s) => s.open.s1?.view.settings ?? s.list.s1?.settings)
    const state = useSessionSettings({ nodeId: 'n1', sessionId: 's1', agent: sessionAgent, running: false, baseSettings: settings, offline: false })
    // 和会话页一样优先读 open view；记录每次提交，包含回复和实时事件之间的布局
    useLayoutEffect(() => { committed.push({ thinking: state.selection?.thinking ?? null, mode: state.selection?.mode ?? null }) })
    return state
  })
  const enqueue = (settings: SessionSettings): void => {
    seq += 1
    actions.enqueueLive(ev({ type: 'settings_changed', settings: { ...settings } }, { session_id: 's1', seq }))
  }
  const frame = (): void => { act(() => { for (const callback of frames.splice(0)) callback(0) }) }
  const reply = async (index: number, settings: SessionSettings): Promise<void> => {
    await act(async () => {
      requests[index]!.resolve({ settings })
      await requests[index]!.promise
      await new Promise((resolve) => setTimeout(resolve, 0))
    })
  }
  return { ...hook, actions, rpc, base, committed, requests, enqueue, frame, reply }
}

beforeEach(() => {
  setSessionSettings.mockReset()
  useUi.setState({ toasts: [] })
})
afterEach(() => {
  useSessions.setState({ open: {} })
  for (const callback of frames.splice(0)) callback(0)
  setRpc(null)
})

describe('useSessionSettings', () => {
  it('keeps the agent default for a cleared option when the daemon event precedes the reply', async () => {
    const sessionAgent = mockAgent({ options: [{ id: 'style', kind: 'text', label: 'Style', default: 'concise' }] })
    const initial = { model: 'mock-large', thinking: 'high', mode: 'ask', options: { style: 'detailed' } }
    const { result, rerender, rpc, enqueue, frame, reply } = await setupLiveSettings(sessionAgent, initial)
    act(() => result.current.onChange({ ...result.current.selection!, options: {} }))
    expect(rpc.calls[0]?.params).toMatchObject({ settings: { options: { style: null } } })
    const adjusted = { ...initial, options: {} }
    enqueue(adjusted)
    frame()
    await reply(0, adjusted)
    expect(result.current.selection?.options).toEqual({ style: 'concise' })
    expect(result.current.pending.size).toBe(0)
    rerender()
    expect(result.current.selection?.options).toEqual({ style: 'concise' })
  })

  it('keeps a daemon thinking adjustment when its event precedes the reply', async () => {
    const { result, rerender, base, enqueue, frame, reply } = await setupLiveSettings()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    const adjusted = { ...base, thinking: 'high' }
    enqueue(adjusted)
    frame()
    await reply(0, adjusted)
    expect(result.current.selection?.thinking).toBe('high')
    expect(result.current.pending.size).toBe(0)
    rerender()
    expect(result.current.selection?.thinking).toBe('high')
  })

  it('shows the daemon thinking adjustment from the reply while its live event is still buffered', async () => {
    const sessionAgent = mockAgent({ models: [{ id: 'deep', label: 'Deep', default: true, thinking: { options: ['low', 'medium', 'high'].map((id) => ({ id, label: id })), default: 'high' } }] })
    const initial = { model: 'deep', thinking: 'high', mode: 'ask' }
    const { result, enqueue, frame, reply } = await setupLiveSettings(sessionAgent, initial)
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    const adjusted = { ...initial, thinking: 'medium' }
    enqueue(adjusted)
    await reply(0, adjusted)
    expect(result.current.selection?.thinking).toBe('medium')
    expect(result.current.pending.size).toBe(0)
    frame()
    expect(result.current.selection?.thinking).toBe('medium')
  })

  it('shows the in-flight value immediately without queued styling and reverts on failure', async () => {
    const request = deferred()
    setSessionSettings.mockReturnValue(request.promise)
    const { result } = setup()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    expect(result.current.selection?.thinking).toBe('low')
    expect(result.current.pending.size).toBe(0)
    expect(result.current.queued).toBe(false)
    await act(async () => {
      request.reject(new Error('settings rejected'))
      await request.promise.catch(() => {})
    })
    expect(result.current.selection?.thinking).toBe('high')
    expect(result.current.pending.size).toBe(0)
    expect(useUi.getState().toasts).toHaveLength(1)
  })

  it('overlays queued changes on the in-flight value and marks only the queued fields', async () => {
    const request = deferred<SessionSettings>()
    setSessionSettings.mockReturnValue(request.promise)
    const { result, rerender } = setup()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan' })
    expect([...result.current.pending]).toEqual(['mode'])
    expect(setSessionSettings).toHaveBeenCalledTimes(1)
    // 请求返回前本轮开始了，后续改动继续排队，不立即发送
    rerender({ running: true, offline: false, base: { model: 'mock-large', thinking: 'low', mode: 'ask' } })
    await act(async () => { request.resolve({ model: 'mock-large', thinking: 'low', mode: 'ask' }); await request.promise })
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan' })
    expect([...result.current.pending]).toEqual(['mode'])
    expect(result.current.queued).toBe(true)
  })

  it('never commits the old open-view value when the event arrives a frame after the reply', async () => {
    const { result, base, committed, enqueue, frame, reply } = await setupLiveSettings()
    const next = { ...base, thinking: 'low' }
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    enqueue(next)
    await reply(0, next)
    expect(useSessions.getState().list.s1?.settings?.thinking).toBe('low')
    expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('high')
    expect(result.current.selection?.thinking).toBe('low')
    expect(result.current.pending.size).toBe(0)
    frame()
    expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('low')
    expect(committed.slice(1).every((value) => value.thinking === 'low')).toBe(true)
    // 确认后后续设备修改仍能生效
    enqueue(base)
    frame()
    expect(result.current.selection?.thinking).toBe('high')
  })

  it('keeps the accepted value while the live event is held during catch-up', async () => {
    const { result, actions, rpc, base, committed, enqueue, frame, reply } = await setupLiveSettings()
    const history = deferred<SessionHistoryResult>()
    rpc.handlers['session.history'] = () => history.promise
    let catching!: Promise<void>
    act(() => { catching = actions.catchUp('n1', 's1') })
    const next = { ...base, thinking: 'low' }
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    enqueue(next)
    await reply(0, next)
    frame()
    expect(useSessions.getState().open.s1?.held).toHaveLength(1)
    expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('high')
    expect(result.current.selection?.thinking).toBe('low')
    await act(async () => { history.resolve({ events: [], has_more: false }); await catching })
    expect(useSessions.getState().open.s1?.held).toHaveLength(0)
    expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('low')
    expect(committed.slice(1).every((value) => value.thinking === 'low')).toBe(true)
  })

  it('follows the first different base-settings event after the reply instead of masking it', async () => {
    const { result, base, enqueue, frame, reply } = await setupLiveSettings()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    await reply(0, { ...base, thinking: 'low' })
    expect(result.current.selection?.thinking).toBe('low')
    enqueue({ ...base, mode: 'plan' })
    frame()
    expect(result.current.selection).toMatchObject({ thinking: 'high', mode: 'plan' })
    expect(result.current.pending.size).toBe(0)
  })

  it('sends queued changes immediately after the reply without waiting for the open view to catch up', async () => {
    const { result, base, rpc, committed, enqueue, frame, reply } = await setupLiveSettings()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    const start = committed.length
    const first = { ...base, thinking: 'low' }
    enqueue(first)
    await reply(0, first)
    expect(rpc.calls.filter((call) => call.method === 'session.set_settings')).toHaveLength(2)
    expect(useSessions.getState().open.s1?.view.settings?.thinking).toBe('high')
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan' })
    const second = { ...first, mode: 'plan' }
    enqueue(second)
    await reply(1, second)
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan' })
    frame()
    expect(committed.slice(start).every((value) => value.thinking === 'low' && value.mode === 'plan')).toBe(true)
  })

  it('immediately restores open-view settings on a failed request', async () => {
    const { result, requests } = await setupLiveSettings()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    await act(async () => {
      requests[0]!.reject(new Error('settings rejected'))
      await requests[0]!.promise.catch(() => {})
    })
    expect(result.current.selection?.thinking).toBe('high')
    expect(result.current.pending.size).toBe(0)
    expect(useUi.getState().toasts).toHaveLength(1)
  })

  it('does not let a queued request mask a different device changing an already accepted field', async () => {
    const { result, base, enqueue, frame, reply } = await setupLiveSettings()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    await reply(0, { ...base, thinking: 'low' })
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan' })
    // 第二个请求只改模式；回复前其他设备把思考改回 high，不能继续覆盖这个字段
    enqueue(base)
    frame()
    expect(result.current.selection).toMatchObject({ thinking: 'high', mode: 'plan' })
    await reply(1, { ...base, mode: 'plan' })
    expect(result.current.selection).toMatchObject({ thinking: 'high', mode: 'plan' })
  })

  it('applies a change straight away when idle', async () => {
    setSessionSettings.mockResolvedValue({ model: 'mock-large', thinking: 'low', mode: 'ask' })
    const { result } = setup()
    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(1))
    expect(setSessionSettings.mock.calls[0]![2]).toMatchObject({ settings: { thinking: 'low' } })
  })

  it('a second change while set_settings is still in flight is queued and sent after it returns (not dropped)', async () => {
    const first = deferred<SessionSettings>()
    setSessionSettings.mockImplementationOnce(() => first.promise).mockResolvedValue({ model: 'mock-large', thinking: 'low', mode: 'plan' })
    const { result } = setup()

    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(1))

    // 第一个还没返回：用户又改了模式
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    expect(setSessionSettings).toHaveBeenCalledTimes(1) // 不会并发地发
    expect(result.current.queued).toBe(true)
    expect(result.current.selection?.mode).toBe('plan') // 控件立刻反映排队的改动

    await act(async () => {
      first.resolve({ model: 'mock-large', thinking: 'low', mode: 'ask' })
      await first.promise
    })
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(2))
    expect(setSessionSettings.mock.calls[1]![2]).toMatchObject({ settings: { mode: 'plan' } })
    await waitFor(() => expect(result.current.queued).toBe(false))
  })

  it('several changes during one in-flight request are merged into a single follow-up update', async () => {
    const first = deferred<SessionSettings>()
    setSessionSettings.mockImplementationOnce(() => first.promise).mockResolvedValue({ model: 'mock-large', thinking: 'low', mode: 'plan', options: { verbose: true } })
    const { result } = setup()

    act(() => result.current.onChange({ ...result.current.selection!, thinking: 'low' }))
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(1))
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    act(() => result.current.onChange({ ...result.current.selection!, options: { verbose: true } }))

    await act(async () => {
      first.resolve({ model: 'mock-large', thinking: 'low', mode: 'ask' })
      await first.promise
    })
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(2))
    expect(setSessionSettings.mock.calls[1]![2].settings).toMatchObject({ mode: 'plan', options: { verbose: true } })
    expect(result.current.selection).toMatchObject({ thinking: 'low', mode: 'plan', options: { verbose: true } })
  })

  it('still queues while the turn is running and applies when it ends', async () => {
    setSessionSettings.mockResolvedValue({ model: 'mock-large', thinking: 'high', mode: 'plan' })
    const { result, rerender } = setup()
    rerender({ running: true, offline: false, base: { model: 'mock-large', thinking: 'high', mode: 'ask' } })
    act(() => result.current.onChange({ ...result.current.selection!, mode: 'plan' }))
    expect(setSessionSettings).not.toHaveBeenCalled()
    rerender({ running: false, offline: false, base: { model: 'mock-large', thinking: 'high', mode: 'ask' } })
    await waitFor(() => expect(setSessionSettings).toHaveBeenCalledTimes(1))
  })
})

describe('useDeviceLabel', () => {
  const NODE = 'n'.repeat(32)
  it('names this device “you”, the daemon “anycon”, known devices by name, and unknown ones by a short id', () => {
    useHub.setState({ snapshot: { ...useHub.getState().snapshot, deviceId: 'self-device-id' } })
    useNodes.setState({
      byId: { [NODE]: nodeEntry({ id: NODE, devices: [{ device_id: 'dev-iphone-0001', name: 'iPhone', kind: 'web' } as never] }) },
      order: [NODE],
      loaded: true,
    })
    const { result } = renderHook(() => useDeviceLabel(NODE))
    expect(result.current('self-device-id')).toBe('you')
    expect(result.current('daemon')).toBe('anycon') // 不是原始的 "daemon"
    expect(result.current('dev-iphone-0001')).toBe('iPhone')
    expect(result.current('abcdef0123456789')).toBe('abcdef01')
  })
})

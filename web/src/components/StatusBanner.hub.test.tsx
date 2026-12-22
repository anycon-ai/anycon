// 和 hub 断开的红条（spec/web.md § 3.4）：连上过之后断开满 2 秒才出现，强制重连、连接卡住时不会消失。
import { act, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { mockRouter } from '@/test/routerMock'
import type { HubSnapshot } from '@/transport/client'
import { useDrafts } from '@/stores/drafts'
import { useEnroll } from '@/stores/enroll'
import { useHub } from '@/stores/hub'
import { useSessions } from '@/stores/sessions'

vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), vi.fn(), {}))
vi.mock('@/transport/instance', () => ({ getClient: () => ({ forceReconnect: vi.fn(), takeOver: vi.fn() }) }))
vi.mock('@/features/push/usePrompt', () => ({ useNotificationsPrompt: () => false, dismissNotificationsPrompt: vi.fn() }))

import { StatusBanner } from './StatusBanner'

const hub = (over: Partial<HubSnapshot>): void =>
  act(() => useHub.getState().setSnapshot({ phase: 'hub_authed', halt: null, attempt: 0, retryInMs: null, deviceId: 'd', paired: true, deviceName: '', ...over }))
const pass = (ms: number): void => act(() => void vi.advanceTimersByTime(ms))
const kind = () => screen.queryByTestId('status-banner')?.getAttribute('data-kind') ?? null

beforeEach(() => {
  vi.useFakeTimers()
  useEnroll.setState({ items: {}, resolved: {}, dialog: null, scannerOpen: false, securityTick: {} })
  useDrafts.setState({ byKey: {}, loaded: {}, inflight: {} })
  useSessions.setState({ list: {}, pending: {}, open: {} })
  useHub.getState().setStarted(false)
  useHub.getState().setStarted(true)
})
afterEach(() => vi.useRealTimers())

describe('hub_reconnecting banner', () => {
  it('appears two seconds after the drop and stays while a reconnect hangs, even though its attempt count is 0', () => {
    hub({})
    render(<StatusBanner nodeId={null} nodeConn="hub_connecting" />)
    hub({ phase: 'hub_disconnected', attempt: 1 })
    hub({ phase: 'hub_connecting', attempt: 0 })
    pass(1_900)
    expect(kind()).toBeNull()
    pass(200)
    expect(kind()).toBe('hub_reconnecting')
    expect(screen.getByTestId('status-banner')).toHaveTextContent(/This browser is disconnected from the hub/)
    pass(60_000)
    expect(kind()).toBe('hub_reconnecting')
    hub({})
    expect(kind()).toBeNull()
  })

  it('does not appear for a reconnect that takes less than that, and counts the next drop from zero', () => {
    hub({})
    render(<StatusBanner nodeId={null} nodeConn={null} />)
    hub({ phase: 'hub_connecting' })
    pass(1_500)
    hub({})
    hub({ phase: 'hub_connecting' })
    pass(1_500)
    expect(kind()).toBeNull()
    pass(600)
    expect(kind()).toBe('hub_reconnecting')
  })

  it('stays hidden during the first connection of the page and shows after it failed', () => {
    render(<StatusBanner nodeId={null} nodeConn={null} />)
    hub({ phase: 'hub_connecting', attempt: 0 })
    pass(30_000)
    expect(kind()).toBeNull()
    hub({ phase: 'hub_disconnected', attempt: 1 })
    expect(kind()).toBe('hub_reconnecting')
  })
})

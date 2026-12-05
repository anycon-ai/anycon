// startTransport 把浏览器的 `online` 事件接到传输层上（spec/web.md § 6.4）：网络回来了就立刻重连 / 探测。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const h = vi.hoisted(() => ({
  onOnline: vi.fn(async () => undefined),
}))

vi.mock('@/transport/instance', () => ({
  getClient: () => ({
    setSink: () => undefined,
    start: async () => undefined,
    onVisible: async () => undefined,
    onOnline: h.onOnline,
    suspendForBackground: () => true,
    stop: () => undefined,
  }),
  rpc: () => ({ request: vi.fn(), isReady: () => false }),
}))

import { startTransport, stopTransport } from './bootstrap'

beforeEach(() => {
  h.onOnline.mockClear()
})
afterEach(() => {
  stopTransport()
})

describe('startTransport — the browser reports the network is back', () => {
  it('hands each `online` event to the client', async () => {
    await startTransport('acct-online-1')
    window.dispatchEvent(new Event('online'))
    expect(h.onOnline).toHaveBeenCalledTimes(1)
    window.dispatchEvent(new Event('online'))
    expect(h.onOnline).toHaveBeenCalledTimes(2)
  })

  it('stopping the transport (sign-out) stops listening', async () => {
    await startTransport('acct-online-2')
    stopTransport()
    window.dispatchEvent(new Event('online'))
    expect(h.onOnline).not.toHaveBeenCalled()
  })
})

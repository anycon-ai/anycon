import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { HubSnapshot } from '@/transport/client'
import { useHub } from './hub'

const snap = (over: Partial<HubSnapshot>): HubSnapshot => ({ phase: 'hub_authed', halt: null, attempt: 0, retryInMs: null, deviceId: 'd', paired: true, deviceName: 'x', ...over })
const set = (over: Partial<HubSnapshot>): void => useHub.getState().setSnapshot(snap(over))
const down = (): number | null => useHub.getState().downSince

describe('when the hub connection was lost', () => {
  beforeEach(() => {
    vi.useFakeTimers({ now: 1_000 })
    useHub.getState().setStarted(false)
  })
  afterEach(() => {
    useHub.getState().setStarted(false)
    vi.useRealTimers()
  })

  it('does not count before the first connection', () => {
    set({ phase: 'hub_disconnected', attempt: 3 })
    expect(down()).toBeNull()
  })
  it('keeps the moment of the drop through retries that reset the attempt count, and clears it once connected', () => {
    set({})
    vi.setSystemTime(5_000)
    set({ phase: 'hub_disconnected', attempt: 1 })
    vi.setSystemTime(9_000)
    set({ phase: 'hub_connecting', attempt: 0 })
    expect(down()).toBe(5_000)
    set({})
    expect(down()).toBeNull()
  })
  it('does not count the time the page spent in the background', () => {
    set({})
    set({ phase: 'hub_disconnected', suspended: true })
    expect(down()).toBeNull()
    vi.setSystemTime(600_000)
    set({ phase: 'hub_disconnected' })
    expect(down()).toBe(600_000)
  })
  it('does not count while no node needs the hub, and starts over after the transport stops', () => {
    set({})
    set({ phase: 'hub_disconnected', idle: true })
    expect(down()).toBeNull()
    set({ phase: 'hub_disconnected' })
    useHub.getState().setStarted(false)
    expect(useHub.getState()).toMatchObject({ downSince: null, connectedOnce: false })
  })
})

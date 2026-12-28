// 点「刷新」换新版本：什么时候重新加载页面、给谁发什么消息、慢的时候告诉用户。
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { MAKE_WAY } from '@/sw/makeWay'
import { SKIP_WAITING } from '@/sw/messages'
import { takeUpdate, UPDATE_SLOW_MS, type RegistrationLike, type WorkerLike } from './swUpdate'

function fakeWorker(state: string) {
  const listeners: Array<() => void> = []
  const worker = { state, postMessage: vi.fn(), addEventListener: (_: 'statechange', l: () => void) => void listeners.push(l) }
  const become = (next: string): void => {
    worker.state = next
    for (const l of listeners) l()
  }
  return { worker: worker as typeof worker & WorkerLike, become }
}

function start(registration: RegistrationLike | undefined) {
  const controllerListeners: Array<() => void> = []
  const reload = vi.fn()
  const onSlow = vi.fn()
  takeUpdate({ registration, container: { addEventListener: (_, l) => void controllerListeners.push(l) }, reload, onSlow })
  return { reload, onSlow, controllerChange: () => controllerListeners.forEach((l) => l()) }
}

describe('takeUpdate', () => {
  beforeEach(() => void vi.useFakeTimers())
  afterEach(() => void vi.useRealTimers())

  it('asks the old version to make way and the new one to take over, then reloads once it controls the page', () => {
    const active = fakeWorker('activated')
    const waiting = fakeWorker('installed')
    const t = start({ active: active.worker, waiting: waiting.worker })
    expect(active.worker.postMessage).toHaveBeenCalledWith({ type: MAKE_WAY })
    expect(waiting.worker.postMessage).toHaveBeenCalledWith({ type: SKIP_WAITING })
    expect(t.reload).not.toHaveBeenCalled()
    t.controllerChange()
    waiting.become('activating')
    waiting.become('activated')
    expect(t.reload).toHaveBeenCalledTimes(1)
  })

  it('reloads a page no service worker controls (hard reload): it never gets controllerchange, only the new version’s own state', () => {
    const waiting = fakeWorker('installed')
    const t = start({ active: fakeWorker('activated').worker, waiting: waiting.worker })
    waiting.become('activating')
    expect(t.reload).not.toHaveBeenCalled()
    waiting.become('activated')
    expect(t.reload).toHaveBeenCalledTimes(1)
  })

  it('just reloads when nothing is waiting any more (another tab already switched)', () => {
    expect(start({ active: fakeWorker('activated').worker, waiting: null }).reload).toHaveBeenCalledTimes(1)
    expect(start(undefined).reload).toHaveBeenCalledTimes(1)
  })

  it('moves on to the newer version when the waiting one is replaced meanwhile', () => {
    const first = fakeWorker('installed')
    const second = fakeWorker('installed')
    const registration: { active: WorkerLike; waiting: WorkerLike } = { active: fakeWorker('activated').worker, waiting: first.worker }
    const t = start(registration)
    registration.waiting = second.worker
    first.become('redundant')
    expect(second.worker.postMessage).toHaveBeenCalledWith({ type: SKIP_WAITING })
    expect(t.reload).not.toHaveBeenCalled()
    second.become('activated')
    expect(t.reload).toHaveBeenCalledTimes(1)
  })

  it('says so when the browser is still waiting for the old version, and not when it was quick', () => {
    const slow = start({ active: fakeWorker('activated').worker, waiting: fakeWorker('installed').worker })
    vi.advanceTimersByTime(UPDATE_SLOW_MS - 1)
    expect(slow.onSlow).not.toHaveBeenCalled()
    vi.advanceTimersByTime(1)
    expect(slow.onSlow).toHaveBeenCalledTimes(1)

    const quick = start({ active: fakeWorker('activated').worker, waiting: fakeWorker('installed').worker })
    quick.controllerChange()
    vi.advanceTimersByTime(UPDATE_SLOW_MS * 2)
    expect(quick.onSlow).not.toHaveBeenCalled()
  })
})

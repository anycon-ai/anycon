// 全局的「分钟时钟」：列表行尾的相对时间（「5 分」）要自己往前走，但不能每行一个定时器。
// 整个页面只有一个定时器：有订阅者时才起，最后一个订阅者走了就停；每到整分钟跳一次，所有行在同一刻一起变。
import { useSyncExternalStore } from 'react'

const MINUTE = 60_000
const listeners = new Set<() => void>()
let timer: ReturnType<typeof setTimeout> | undefined

function schedule(): void {
  timer = setTimeout(() => {
    for (const l of listeners) l()
    schedule()
  }, MINUTE - (Date.now() % MINUTE))
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener)
  if (timer === undefined) schedule()
  return () => {
    listeners.delete(listener)
    if (listeners.size === 0 && timer !== undefined) {
      clearTimeout(timer)
      timer = undefined
    }
  }
}

// 取到整分钟：同一分钟里反复读是同一个值（useSyncExternalStore 要求），第一次渲染时也是现在
const snapshot = (): number => Math.floor(Date.now() / MINUTE) * MINUTE

/** 当前时间（取整到分钟），每分钟更新一次；所有调用方共用一个定时器。 */
export function useMinuteClock(): number {
  return useSyncExternalStore(subscribe, snapshot, snapshot)
}

// 换成已经就绪的新版本（spec/web.md § 8）：用户点了横幅上的「刷新」之后做的事。
//
// 不能只等「控制者换了」这一个信号：
// - 强制刷新（⌘⇧R）打开的页面不受 service worker 控制，新版本接管时它收不到 `controllerchange`，要看新版本自己的状态；
// - 旧版本手上还有没结束的事件时，浏览器会等它（Chrome 最多 5 分钟），所以先请它让位（`sw/makeWay.ts`），还是慢就告诉用户在等什么。
import { SKIP_WAITING } from '@/sw/messages'
import { MAKE_WAY } from '@/sw/makeWay'

/** 点了「刷新」这么久还没换过去，就说明在等什么（毫秒）。平常 1 秒左右。 */
export const UPDATE_SLOW_MS = 3000

export interface WorkerLike {
  readonly state: string
  postMessage(message: unknown): void
  addEventListener(type: 'statechange', listener: () => void): void
}

export interface RegistrationLike {
  readonly waiting: WorkerLike | null
  readonly active: WorkerLike | null
}

export interface TakeUpdateDeps {
  registration: RegistrationLike | undefined
  container: { addEventListener(type: 'controllerchange', listener: () => void): void }
  reload(): void
  onSlow(): void
}

export function takeUpdate({ registration, container, reload, onSlow }: TakeUpdateDeps): void {
  let done = false
  const finish = (): void => {
    if (done) return
    done = true
    clearTimeout(slow)
    reload()
  }
  const slow = setTimeout(onSlow, UPDATE_SLOW_MS)

  const activate = (): void => {
    const next = registration?.waiting
    // 没有在等的版本：别的标签页已经让它接管了，重新加载就是新版本
    if (!next) return finish()
    next.addEventListener('statechange', () => {
      if (next.state === 'activated') finish()
      // 等的时候又来了一个更新的版本，把它顶掉了：换成等那一个
      else if (next.state === 'redundant' && !done) activate()
    })
    registration.active?.postMessage({ type: MAKE_WAY })
    next.postMessage({ type: SKIP_WAITING })
  }

  container.addEventListener('controllerchange', finish)
  activate()
}

// 旧版本让位（spec/web.md § 8）：新版本 `skipWaiting` 之后，浏览器还要等旧 service worker 手上的事件都结束才换过去——
// 一个迟迟不回的网络请求能让用户点了「刷新」之后最多等 5 分钟（Chrome 的上限）。页面点「刷新」时先给旧版本发 `MAKE_WAY`，
// 它把经自己转发、还没回来的请求中断掉，事件随之结束。

/** 页面发给**正在用的** service worker 的消息：要换新版本了，别再占着。 */
export const MAKE_WAY = 'anycon:make-way'

export interface Abortable {
  /** 现在发出的请求该带的信号。 */
  signal(): AbortSignal
  /** 中断到目前为止发出的请求；之后的请求不受影响（换版本没成时，这个 service worker 还要接着用）。 */
  abort(): void
}

export function abortable(): Abortable {
  let current = new AbortController()
  return {
    signal: () => current.signal,
    abort: () => {
      const old = current
      current = new AbortController()
      old.abort()
    },
  }
}

// 页面和 service worker 都要用的消息名。单独一个文件：页面引用它不会把 service worker 的逻辑（`install.ts`）带进主包。

/** 页面要求新版本接管时，发给等待中的 service worker 的消息（和 workbox-window 的 `messageSkipWaiting` 同一个）。 */
export const SKIP_WAITING = 'SKIP_WAITING'

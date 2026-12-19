import '@testing-library/jest-dom/vitest'
import 'fake-indexeddb/auto'
import { cleanup } from '@testing-library/react'
import { afterEach } from 'vitest'
import '@/i18n'

// jsdom 缺的浏览器 API（Radix / 虚拟列表 / 媒体查询要用）
class NoopObserver {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}
globalThis.ResizeObserver ??= NoopObserver as unknown as typeof ResizeObserver
globalThis.IntersectionObserver ??= NoopObserver as unknown as typeof IntersectionObserver
// jsdom 没有 URL.createObjectURL，vitest 里的是 Node 的版本、认不了 jsdom 的 Blob：换成可预期的假实现
let blobUrlSeq = 0
URL.createObjectURL = () => `blob:test/${++blobUrlSeq}`
URL.revokeObjectURL = () => {}
Element.prototype.hasPointerCapture ??= () => false
Element.prototype.releasePointerCapture ??= () => {}
Element.prototype.setPointerCapture ??= () => {}
Element.prototype.scrollIntoView ??= () => {}
// jsdom 31.3 起自带 matchMedia（按 1024×768 的窗口求值，方法在原型上）。测试统一用这个可预期的桩：
// 所有 min-width 都成立（宽屏布局），其余查询不成立，返回对象上的方法是自有属性，`{ ...matchMedia(q) }` 也带得上。
// 要别的视口用 `test/viewport.ts`。
window.matchMedia = ((query: string) => ({
  matches: /min-width/.test(query),
  media: query,
  onchange: null,
  addEventListener: () => {},
  removeEventListener: () => {},
  addListener: () => {},
  removeListener: () => {},
  dispatchEvent: () => false,
})) as unknown as typeof window.matchMedia

afterEach(() => {
  cleanup()
})
